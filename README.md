<div align="center">

# Ripple

Dynamic Island, but for everyone.

Ripple is a native desktop app for Windows, Linux, and macOS, written in Rust with [Rune](https://github.com/anomalyco/rune). It puts a Dynamic Island-style bar at the top of your screen. It shows notifications, widgets, and an AI assistant, and stays compact until you hover over it or click it.

[![License](https://img.shields.io/badge/License-MIT-green)](LICENSE)
[![Version](https://img.shields.io/badge/Version-0.11.0-blue)](Cargo.toml)

https://github.com/user-attachments/assets/44171a15-ad2e-4f5f-989c-26578ba98882

</div>

## Features

### Island

- The Island follows you across every desktop and monitor.
- Notch Mode on macOS moves the Island into the MacBook notch. Mini notch keeps that look, pinned to the top edge, on displays without a notch.
- Standby mode is on by default, so the Island rests in Quick Mode instead of hiding. You can also make it rest in Large Mode.
- While an app is full screen, the Island can switch to standby mode, hide when inactive, turn standby mode off, or make no change (the default). Native Wayland windows don't report full screen.
- Hide for apps (Settings → Features) hides the Island while an app you chose has focus, even with music playing. Alerts, a hover and the shortcut still bring it out. On Wayland it works only on GNOME with the [Window Calls](https://github.com/ickyicky/window-calls) extension.
- Keep maximized windows below the Island (Settings → Appearance, off by default) reserves the top of its display, down to the bottom of the compact Island, on Windows, X11, GNOME, KDE Plasma and other layer-shell compositors. It needs the Island at the top, and on X11 no display above its own. The space stays reserved while the Island hides itself, so windows don't jump; hiding Ripple from the tray, quitting or turning the setting off frees it. On layer-shell compositors a panel at the top moves below the Island too. If Ripple crashes on Windows, the space stays reserved until Explorer notices. macOS has no way to do this.
- The open Island closes once the pointer leaves it and a safe zone around it (16pt by default); a click in that zone closes it too. You can keep Large Mode open after the pointer leaves, until you click the Island or press the shortcut.
- On Windows and macOS, Hide from screen capture (Settings → Appearance, off by default) keeps the Island out of screenshots, recordings and screen sharing.
- Corners use iOS-style radii.
- Themes include Win95, SleekBlack, and more.
- Glass (macOS 26 and later) makes the Island, its dock and bubbles Apple's Liquid Glass, drawn by macOS itself. Windows and Linux have no Liquid Glass, only blur, so the setting isn't offered there.
- On Linux, clicks pass through the empty area around the Island to the windows underneath.

### Tabs

- Search works like Spotlight: it lists matching apps first, then files from the OS search index (Spotlight, Windows Search, or on Linux GNOME LocalSearch or KDE Baloo), then a web search on Google, DuckDuckGo, Brave Search, Bing, or Startpage. Pick the engine in Settings.
- Workflows & QA opens a saved set of URLs with one click and keeps quick-access apps. A quick app that is already open comes forward instead of starting again, unless its entry has arguments. On Linux that works on X11, and on Wayland for XWayland apps under GNOME and Plasma, or every app under GNOME with the [Window Calls](https://github.com/ickyicky/window-calls) extension; elsewhere the app is launched. In its settings, put an app in a group to show it under that title, and record a global hotkey that opens it from anywhere without opening the Island. Ripple refuses a hotkey it already uses, and tells you at launch, and in Settings, when another program has one.
- Overview shows the time, weather, and battery. While music plays, it also shows the current track with playback controls. Long titles scroll with soft blurred edges, and the track stays on screen for 3 seconds after you pause. Turn on synced lyrics in its settings to see the current line under the player; Ripple looks them up on [LRCLIB](https://lrclib.net) by title and artist. When several players play at once, the player names the one shown and its ⇄ button switches to the next; Ripple keeps to your choice while it plays, or while it is paused and nothing else plays.
- Weather shows the current conditions, an hourly forecast for the next 24 hours and a five-day forecast. Save the cities you want in its settings and switch between them on the tab; the Overview, the rain alert and the sunrise and sunset themes follow the one you pick. Its map button shows the last hour of rain and snow radar around that city, to step through or play. Nothing for the map is fetched until you open it. Then Ripple asks [RainViewer](https://www.rainviewer.com) for the radar and [OpenStreetMap](https://www.openstreetmap.org/copyright) for the map, as tiles covering about 300 km around the city, so both see your IP address and that region. RainViewer offers its radar free for personal and educational use.
- AI Assistant answers questions using Groq, OpenRouter, Google Gemini, Ollama or LM Studio. Groq, OpenRouter and Gemini need an API key (Gemini's comes from [Google AI Studio](https://aistudio.google.com/apikey)); Ollama and LM Studio run on your own computer and need none. Pick the provider, model and base URL in its settings.
- Clipboard keeps your clipboard history, images included. Search it, and pin items with the star to keep them on top and across restarts. A copy that its app marks as secret or not to be recorded, as password managers do, is left out. The QR button on a text shows it as a QR code to scan with your phone, made on your computer; a text over 2,953 bytes is too long for one. Click an item to paste it into the window you were using, or pick several with **Paste in order** and paste them one after another, nothing added between them (Windows, X11 and macOS, where Ripple needs Accessibility access). On Wayland, and in apps that can't be pasted into, the item is copied instead.
- Tasks is a to-do list. The controls under the field set a task's priority, due date and time (the arrows step a day or 30 minutes), and whether it repeats daily, weekly or monthly. Press a task to edit it. Typing `@` or `[[` in a task links it to a note or another task, shown under its title to open. Ticking a repeating task brings it back due next time, and the Island shows a reminder when a task falls due (9:00 for a day without a time). One that fell due while Ripple was closed shows when it next runs. Tasks can sync with Nextcloud Tasks (CalDAV), where these are its priority, due date and repeat; ticking a task marks it done there. A repeat Ripple can't follow (every 2 weeks, set days) is left to Nextcloud: tick that task there.
- Calendar shows a month with today marked, and the picked day's events beside it. Type an event to add it to the picked day (start it with a time, like `09:30 Standup`), and press an event to edit it. Page through months, and press Today to jump back. Events can sync with a Nextcloud calendar (CalDAV); a repeating or multi-day event shows on each of its days (one whose repeat rule Ripple can't follow, such as the last weekday of a month, shows only on its first), and events that ended over a year ago drop out. An edit is written over the event there, so its description, alarms and length are kept. A repeating event can be renamed here but only moved in Nextcloud.
- Notes keeps notes in a list beside an editor. A note's first line is its title. The editor previews Markdown as you type: headings, bold, lists, checkboxes, code, links and tables show styled, and the line you're editing shows its markup. For a code scratchpad, fence a block with its language (```` ```rust ````, `python`, `sql`, 80 in all) and it shows in syntax colours; a block with no language stays plain. Pin a note with the star to keep it on top, and search to filter the list. Type `@` or `[[` to pick a note or task to link to (arrows and Enter, or a click; Escape closes the list), which writes `[[Name]]`. A link opens the note titled Name, or else the task, or starts that note if there is none. Notes can sync with Nextcloud Notes. Set the account in the tab's settings page.
- Stremflix shows Continue Watching from [Stremflix-rs](https://github.com/theoneand33/stremflix-rs) when it is open. Click a title to resume it in Stremflix-rs. Set `STREMFLIX_RS_API` if Stremflix-rs serves its API on another address.
- System shows CPU, memory, storage, network and battery use, the apps using the most CPU and memory, and the battery levels of connected Bluetooth devices that report one (the three lowest).
- AI Limits shows how much of each coding agent's plan is used and when it resets: Claude Code, Codex, GitHub Copilot, OpenCode Go and Grok Build. It reads the sign-in each CLI already saved and lists only the agents signed in on this computer. For more accounts, add Claude Code or Codex config folders (one per account) in its settings; every Claude and Codex account in CLIProxyAPI's auth folder (`~/.cli-proxy-api` by default) shows too. When a token in a Claude Code or Codex config folder has expired, Ripple renews it with the saved refresh token and writes the new tokens back, so the CLI stays signed in. CLIProxyAPI renews its own.
- Shelf stashes files: drag a file over the Island and it opens the Shelf to drop it in. Drag files back out to use them. Both directions work on macOS, Windows, X11, KDE Plasma and other layer-shell compositors, and GNOME (where the Island runs under XWayland). Press a file to select it (Shift or Ctrl/⌘ adds more), then the folder button, or New Folder with Selection in a file's menu, moves the selection into a new folder beside the first file. Right-click an image, audio, video or document file and pick Convert To to make a copy in another format beside it, which joins the Shelf: PNG, JPEG, lossless WebP or TIFF for images (an animated GIF, WebP or PNG stays animated in PNG and WebP, and gives its first frame to the others), MP3, M4A, WAV or FLAC for audio, MP4, WebM, GIF or MP3 for video, and PDF for DOCX, ODT, XLSX and PPTX. With several files selected, Convert Selection To converts them all, to the formats every one of them can take; any that fail are listed and the rest still convert. Audio and video need [`ffmpeg`](https://ffmpeg.org) installed. So do HEIC photos on Windows and Linux (8.1 or later for most phones' photos). Documents need [LibreOffice](https://www.libreoffice.org). Choose folders to track in its settings page and each file that arrives in one joins the Shelf once it is fully written (on all three OSes). Files already there, and files that arrive while Ripple is closed or the drive is unplugged, don't join; nor do hidden files, unfinished downloads and subfolders. Ripple never moves, changes or deletes a tracked file by itself and keeps it off Nextcloud, but renaming it on the Shelf, putting it in a new folder or dragging it out to move it acts on the file itself, as for any Shelf file. The Shelf keeps the newest 100 tracked files.
- Phone transfer moves files between the Shelf and a phone with no app, on Windows, Linux and macOS: press the phone button on the Shelf (or Send to Phone in a file's menu), then scan the QR code with a phone on the same network. Files from the phone land in `Downloads/Ripple` and join the Shelf. Folders can't be sent; zip them first. A port is open only during a transfer, for the first phone that scans the code, and closes when you end it, after 5 minutes without activity, or after an hour. The connection is plain HTTP, so others on the network could see the files: use a network you trust. Windows may ask to let Ripple through its firewall the first time.
- T3 Code starts an agent thread on a project on one of your T3 devices. You choose the model, the worktree, and the linked environment.
- Coding Agents lists your running Claude Code, Codex, OpenCode and other agent sessions, and whether each is working, idle or waiting on you. Allow or deny an agent's permission request, or answer its questions, right on the Island. A new request brings the Island up on this tab. See [Connecting coding agents](#connecting-coding-agents).
- Pomodoro runs focus rounds with breaks between them, 25 and 5 minutes unless you set other lengths in its settings. You can also set a long break there, taken after every fourth round (off by default). It has a timer and a stopwatch beside it. Give the timer a label ("pasta") to see it on the compact Island while it runs and when it ends. While one runs, the compact Island shows its time beside a ring; a finished timer stays there until you open the tab. A short sound plays when a phase or the timer ends; turn it off in its settings. Quiet hours silence it.
- Downloads show as a live activity: a ring fills as they progress. On Linux the percent comes from the app's launcher progress (Firefox, Chrome and KDE apps, on Wayland or X11, under Plasma, GNOME and others), on macOS from what browsers report to Finder. On Windows, and for Linux apps that report nothing, partial files in the Downloads folder show, without a percent. A download that finishes turns its ring into a tick for a moment.
- Match found: when a multiplayer game pops a match while you're tabbed out, the Island shows it in green with a Show button that brings the game forward. It covers Counter-Strike 2, Dota 2, Deadlock, Valorant, Overwatch 2, Marvel Rivals, Apex Legends, Rocket League, Fortnite, Call of Duty and about 20 more, from the game flashing its taskbar entry on Windows and on Linux (X11, or XWayland under GNOME and Plasma Wayland: Proton games and Steam's native builds). League of Legends shows its ready check on Windows and macOS with an Accept button. It shows even in quiet hours.
- Calculator shows the answer as you type a sum (+ - × ÷ ^, % as remainder, and brackets). It also converts units and currencies, like `5 km to mi`, `100 °F to C` or `20 usd in eur` (reference rates from Frankfurter, fetched when the tab first opens). Press Enter to keep it on the history tape, which is kept across restarts.
- Stocks shows a watchlist of tickers from Yahoo Finance, and your portfolio from a [Sure](https://sure.am) server's investment and crypto accounts. Every account converts into one currency (USD unless you set another) at Frankfurter's reference rates before the totals.
- Controls switches Wi-Fi, Bluetooth, mute and Keep Awake (holds off sleep until you turn it off or Ripple quits; `systemd-inhibit` on Linux, `caffeinate` on macOS), and locks, sleeps, restarts or shuts down the computer. Restart and Shut Down ask for a second press. It also switches the dark theme (Windows, macOS, GNOME and KDE Plasma 6), and Night Light and Do Not Disturb (GNOME and Plasma 6; Windows and macOS have no supported way, so they show as unavailable there). Each display whose brightness can be set gets a slider: the built-in one on every OS, Apple's own monitors on macOS, and other external monitors that take DDC/CI on Windows and Linux (with `ddcutil` installed and access to I2C). Each app playing sound gets a volume slider and a mute button (Windows and Linux; macOS lets no app set another's volume), and with more than one output device you can pick which one plays. On macOS, the first theme switch asks to let Ripple control System Events. On macOS, Bluetooth needs `blueutil`, and Lock sleeps the display, which locks when a password is asked on wake.
- Color Picker samples any pixel on screen and shows it as HEX, RGB, HSL and OKLCH; press a format to copy it.
- Screen Text: select part of the screen and its text is read (OCR) and copied. It runs PaddleOCR's PP-OCRv6 small models on your machine; the first capture downloads them (about 30 MB). Each QR code in that part shows what it says, with a Copy button, and an Open button for a web link; nothing opens until you press it. Copy or save the last shot as a PNG, or mark it up first (the pencil) with arrows, boxes, text and blur; Undo or Ctrl+Z (Cmd+Z on macOS) takes the last mark back, and Copy and Save include the marks. A blur replaces what it covers instead of softening it, so it can't be undone from the picture. Text already read from the shot stays as it was read. A screenshot shortcut (off until you set one in Settings → General) takes a shot without reading it and opens it here.
- Translate turns a typed or copied text into one of 16 languages with the AI Assistant's provider, whatever language it is in. Nothing is sent until you press Translate: then the text, up to 5,000 characters, goes to the provider named beside the button (Groq unless you pick another in its settings; Ollama and LM Studio run on your own computer). It works on Windows, Linux and macOS.
- Teleprompter scrolls a script up past the top of the screen, near the camera, at the words a minute you set. Type or paste the script, or take a copy of a note; it is kept across restarts. The open Island stays open while it plays, even when the pointer leaves, and alerts don't close it. It stops when you pause it, change tab or close the Island, and at the end of the script, when the Island closes after a few seconds. While the Island has keyboard focus, Space plays and pauses, Up and Down change the speed, and Home goes back to the start; the mouse wheel moves through the script. On Windows and macOS, turn on Hide from screen capture (Settings → Appearance) to keep it out of a shared screen; Linux can't hide it.
- World Clocks shows the time in the cities you add on the tab, with today's sunrise and sunset there and the moon's phase. Open-Meteo looks each city up.
- Discord shows the voice channel you're in on the Discord desktop app: who is there, who is speaking, and who is muted. Mute, deafen or leave the call from the Island. The Overview's Discord Voice widget shows the channel's members and a mute button. Discord lets only an app's own testers read voice, so you use your own app: in the [Discord Developer Portal](https://discord.com/developers/applications), create an application, add `http://127.0.0.1` as an OAuth2 redirect, and paste its client ID and secret into the tab's settings. Discord asks you once to approve it. The tab stays hidden until you add an app.
- Habits tracks things to do every day. Only today can be ticked off; the six days before it show as history, beside each habit's streak of days in a row.
- Screen Time shows how long each app was in front, today or over the past 7 days. It is off until you turn it on in the tab. It records only the app and its time, never window titles, files or sites, and keeps the last 8 days in `screentime.json` next to `prefs.json`: not in exported settings, and never synced. Turning it off keeps those days until you press Clear. Time in Ripple itself, with the screen locked, or with no keyboard or mouse input for 5 minutes isn't counted, so neither is a film, a call or a controller game that runs that long without any. It works on Windows, macOS and Linux under X11, and on GNOME Wayland with the [Window Calls](https://github.com/ickyicky/window-calls) extension; other Wayland desktops don't say which app is in front, so the tab tells you and counts nothing. On Linux, a screen locker that doesn't tell systemd-logind (i3lock) counts as no input.
- Plugins shows panels you write in Lua, and their live activities on the compact Island: drop a `.lua` file in the `plugins` folder next to `prefs.json`. See [PLUGINS.md](PLUGINS.md) for the API and how to test a plugin without a display.

You can reorder and hide tabs in Settings.

### Alerts

Ripple alerts you when a charger connects or the battery runs low, when a Bluetooth device connects, disconnects or runs low (20%, 10% and 5%), and when an app starts using your camera or microphone. On Windows, a Bluetooth LE mouse or keyboard that goes to sleep stays connected for these alerts, so switching one off shows none.

VPN alerts (off by default; Settings → Features) show when a VPN connects, changes exit or drops. While it is up, the compact Island shows its exit country and IP. Ripple looks those up on [ipinfo.io](https://ipinfo.io), or on a service whose URL you set; ipinfo.io also steps in when yours fails.

When the computer goes offline, an Offline live activity shows until it is back. See [The three modes](#the-three-modes) for how Ripple tells.

On Linux, Ripple can mirror other apps' desktop notifications as alerts. Turn on Mirror notifications in Settings → Features. Windows and macOS don't let Ripple read them.

When a mirrored notification, a plugin's alert or a `ripple notify` text holds a verification code, the alert has a Copy button for it.

Scripts can raise their own alert: `ripple notify "Build passed"`.

Quiet hours hold back the alerts that can wait between the times you set, and can also hold them while an app is full screen. Water, break, rain, task, event, coding agent and update alerts show once quiet hours end. So do plugin, `ripple notify` and mirrored notification alerts, unless they are over five minutes old by then. Downloads don't show. Low battery still shows.

Once a day Ripple checks GitHub for a newer release and shows an alert when there is one. Turn it off in Settings → General.

### Settings

Settings open in their own window from the gear button on the Island. Changes apply to the Island right away. The search box at the top lists only the settings whose names match. Settings → General exports every setting to a file and imports one back; an import that isn't a whole Ripple settings file changes nothing. The file holds your API keys and passwords, so keep it private.

Settings → General → Profiles keeps several sets of settings under names, like Work and Evening. Each profile has its own tabs and their order, Overview tiles, appearance, standby, hiding and quiet hours, and a change you make goes into the one in use. Everything else is shared, so switching never touches notes, tasks, files, history, accounts or API keys. Switch by hand, or give a profile a start time: it runs until the next profile's start, past midnight too, and the first one listed wins when two start together. A switch by hand lasts until the next start. An open Island changes once it closes, and a start missed while Ripple was closed or the computer slept is followed as soon as it runs again.

## Quick start

### Installation

Download the latest release for your platform:

- Windows: the `Setup` `.exe`, which installs Ripple for your account and adds it to the Start menu, or the `.zip` to run it without installing
- macOS: `.dmg` (Intel and Apple Silicon)
- Linux: `.AppImage` or `.tar.gz`

[Download Latest Release](https://github.com/theoneand33/Ripple/releases)

### First run

1. Install and launch Ripple. The Island appears at the top of your screen.
2. Hover over it to see Quick Mode.
3. Click it to open Large Mode.
4. Click the gear button on the Overview tab, or Settings in the tray menu, to open Settings.

### Connecting T3 Code

Open Settings and add a device under T3 Code Devices with a name, URL, and bearer token. For linked environments, Ripple signs in to the device's `/mcp` endpoint and caches the 30-day token (`t3-mcp-tokens.json` next to the settings file), so it does not register a new client on every launch.

### Connecting coding agents

The Coding Agents tab learns about sessions from a hook: `ripple hook <agent>` reads the agent's hook event as JSON on stdin. For a permission request it waits until you answer on the Island, then prints the decision. If Ripple isn't running, or you leave the request alone until the agent's hook timeout, the agent asks in its terminal as usual. The files go in an `agents` folder next to `prefs.json`.

Claude Code: add this to `~/.claude/settings.json`. For Codex, put the same `hooks` in `~/.codex/hooks.json` with `ripple hook codex`, then trust them with `/hooks`.

```json
{
  "hooks": {
    "SessionStart": [{ "hooks": [{ "type": "command", "command": "ripple hook claude" }] }],
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "ripple hook claude" }] }],
    "PermissionRequest": [{ "hooks": [{ "type": "command", "command": "ripple hook claude", "timeout": 600 }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "ripple hook claude" }] }],
    "SessionEnd": [{ "hooks": [{ "type": "command", "command": "ripple hook claude" }] }]
  }
}
```

Claude Code's questions (AskUserQuestion) come through `PermissionRequest` and show as choices to pick. Codex has no hook for its questions, so you answer those in Codex.

OpenCode: copy [`integrations/opencode/ripple.ts`](integrations/opencode/ripple.ts) to `~/.config/opencode/plugins/`. It reports sessions and permission requests. You answer OpenCode's questions in OpenCode.

Any other agent: run `ripple hook <name>` from its hooks with Claude Code's JSON fields (`session_id`, `cwd`, `hook_event_name`, `prompt`, `tool_name`, `tool_input`, `last_assistant_message`). For `PermissionRequest`, it prints `{"hookSpecificOutput": {"decision": {"behavior": "allow"}}}` or `"deny"`, or prints nothing when it has no answer.

## How to use

### The three modes

Still Mode is the compact idle state. With standby mode on, the Island rests in Quick Mode instead.

When the computer loses the internet, an Offline live activity shows beside the time until it is back; press it to open Controls. Ripple sends nothing to check: it asks the OS. Windows and NetworkManager (`nmcli`) test the internet itself. macOS, and Linux without NetworkManager, only know whether there is a route out, so they show Offline when the network is gone, not when Wi-Fi is up but the internet is down.

Quick Mode appears when you hover over the Island. It shows the time, weather, and battery, or the current track with playback controls when music is playing.

Large Mode opens when you click the Island. It shows the full interface with every tab.

### Chatting with the AI Assistant

Ask a follow-up under the answer. Ripple sends the latest earlier questions and answers along with it, up to 10 of them and 16,000 characters. The conversation is kept in memory only: New chat, or quitting Ripple, clears it.

### Switching tabs

- Arrow keys move between tabs.
- The mouse wheel scrolls between tabs.
- Ctrl + 1 to 8 jumps to a tab, and Ctrl + 9 to the last tab (Cmd on macOS).
- While a button in the tab bar has focus, type a tab's name to jump to it. Letters typed within a second add up, so `ca` picks Calendar.

## Build and development

### Prerequisites

- Rust 1.99 or newer, the version Rune pins (`rustup` or your distribution's package)
- Linux: the development packages for `libxkbcommon` and `wayland` (`sudo apt-get install libxkbcommon-dev libwayland-dev`, or `sudo dnf install libxkbcommon-devel wayland-devel`)
- Windows: the Visual Studio C++ build tools
- macOS: Xcode Command Line Tools

At runtime on Linux, now playing and media keys use `playerctl`, Bluetooth uses `bluetoothctl`, the microphone check, app volumes and output picker use `pactl` (PulseAudio 16 or newer, or PipeWire), the camera check uses `fuser`, the brightness of external monitors uses `ddcutil`, and the timer's sound plays with `pw-play`, `paplay`, `aplay` or `canberra-gtk-play`, whichever works first. Ripple runs on X11, or on XWayland in a Wayland session. On Wayland, closing the Island hands focus back through `busctl`: on KDE Plasma by a KWin script, and on GNOME only when the [Window Calls](https://github.com/ickyicky/window-calls) extension is installed. On Wayland the global hotkey goes through the desktop portal (KDE Plasma 6 and GNOME 48 or newer), which may ask to allow it, and asks for the whole set again when you add one. There the desktop has the last word: it may give a shortcut other keys than you recorded, and it doesn't tell Ripple which program has one that is taken; Ripple writes a hidden `io.github.theoneand33.Ripple.desktop` to `~/.local/share/applications` for the portal to recognize it.

### Run

```bash
git clone https://github.com/TopMyster/Ripple.git
cd Ripple
cargo run
```

Settings are saved as JSON in `prefs.json` in the app's config folder: `~/.config/Ripple` on Linux, `%APPDATA%\Ripple` on Windows, `~/Library/Application Support/Ripple` on macOS.

### Test

```bash
cargo test
```

Debug builds also render headlessly, so you can check a change without a display:

```bash
cargo run -- --list-scenes
cargo run -- --window island --scene large --snap island.png
cargo run -- --window settings --snap settings.png --size 520x1400
```

### Build a release

```bash
cargo build --release
```

The binary is `target/release/ripple` (`ripple.exe` on Windows). CI packages it as a `.dmg`, a Windows setup `.exe` (`assets/windows-setup.iss`), a `.zip`, an `.AppImage` and a `.tar.gz`; see `.github/workflows/build.yml`.

## Contributing

Bug reports, fixes, features, documentation, themes, and ideas are all welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines.

## License

Ripple is open source under the [MIT License](LICENSE).

## Credits 
- [TopMyster](https://github.com/TopMyster) for original project
