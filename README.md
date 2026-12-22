<div align="center">

# Ripple

Dynamic Island, but for everyone.

Ripple is a native desktop app for Windows, Linux, and macOS, written in Rust with [Rune](https://github.com/anomalyco/rune). It puts a Dynamic Island-style bar at the top of your screen with notifications, widgets, and an AI assistant, and stays compact until you hover over it or click it.

[![License](https://img.shields.io/badge/License-MIT-green)](LICENSE)
[![Version](https://img.shields.io/github/v/release/theoneand33/Ripple?label=Version&color=blue)](https://github.com/theoneand33/Ripple/releases/latest)

https://github.com/user-attachments/assets/44171a15-ad2e-4f5f-989c-26578ba98882

</div>

## Features

### Island

- The Island follows you across every desktop and monitor.
- Notch Mode on macOS moves the Island into the MacBook notch. Mini notch keeps that look on displays without one.
- Standby mode (on by default) rests the Island in Quick Mode instead of hiding it, or in Large Mode if you prefer.
- While an app is full screen, the Island can switch to standby, hide when inactive, turn standby off, or stay as it is (the default). Native Wayland windows don't report full screen.
- Presentation privacy hides private content while you present or share your screen, until you turn it off; it stays on through a restart. Turn it on with the eye button on the Overview, from the tray menu, in Settings → Features, or with a shortcut you record in Settings → General. It hides the Clipboard, Stocks, Notes, Tasks, Calendar, AI Assistant, Translate, T3 Code, Coding Agents, AI Limits, Shelf, Stremflix, Calculator, Habits, Screen Time, Screen Text, Teleprompter, Plugins and Weather tabs and their Overview tiles; the text, codes and buttons' names of alerts; track titles and covers; file results in Search; Discord names; timer labels; build names; VPN addresses; and the accounts, places and folders in Settings. The names of your quick apps, workflows, World Clocks cities and audio devices still show. A crossed-out eye on the Island tells you it is on.
- Hide for apps (Settings → Features) hides the Island while a chosen app has focus, even with music playing. Alerts, a hover and the shortcut still bring it out. On Wayland this needs GNOME with the [Window Calls](https://github.com/ickyicky/window-calls) extension.
- Keep maximized windows below the Island (Settings → Appearance, off by default) reserves the top of the display on Windows, X11, GNOME, KDE Plasma and other layer-shell compositors. It needs the Island at the top, and on X11 no display above its own. The space stays reserved while the Island hides itself, and is freed when you hide Ripple from the tray, quit, or turn the setting off. On layer-shell compositors a top panel moves below the Island too. If Ripple crashes on Windows, the space stays reserved until Explorer notices. macOS can't do this.
- The open Island closes once the pointer leaves it and a safe zone around it (16pt by default), or on a click in that zone. You can instead keep Large Mode open until you click the Island or press the shortcut.
- Bounce when opening and closing (Settings → Appearance, on by default): off, the Island and its panels move as long but stop without overshoot. When the system asks to reduce motion (Windows animation effects off, macOS Reduce Motion, GNOME animations off, KDE animation speed at instant), the Island changes size at once instead, whatever this setting says.
- On Windows and macOS, Hide from screen capture (Settings → Appearance, off by default) keeps the Island out of screenshots, recordings and screen sharing.
- Corners use iOS-style radii. Themes include Win95, SleekBlack, and more.
- Glass (macOS 26 and later) draws the Island, its dock and bubbles in Apple's Liquid Glass. Windows and Linux only have blur, so the setting isn't offered there.
- On Linux, clicks pass through the empty area around the Island.

### Tabs

- Search works like Spotlight: open visible Ripple tools, Settings pages and individual settings by name. It also finds installed apps and files from the OS search index (Spotlight, Windows Search, or GNOME LocalSearch or KDE Baloo on Linux). You can search the web with Google, DuckDuckGo, Brave Search, Bing, or Startpage.
- Workflows & QA opens a saved set of URLs with one click and keeps quick-access apps. A quick app that is already open comes forward instead of starting again, unless its entry has arguments. On Linux that works on X11, for XWayland apps under GNOME and Plasma, and for every app under GNOME with [Window Calls](https://github.com/ickyicky/window-calls); elsewhere the app is launched. In its settings you can group apps under a title and record a global hotkey for each. Ripple refuses a hotkey it already uses and tells you when another program has one.
- Overview shows the time, weather, battery and, while music plays, the current track with playback controls. Click the time left to show the track length, and click again to switch back. The track stays for 3 seconds after you pause. Synced lyrics (off by default) show the current line, looked up on [LRCLIB](https://lrclib.net) by title and artist. When several players play at once, the ⇄ button switches between them, and Ripple keeps to your choice.
- Weather shows current conditions, the next 24 hours and five days. Save cities in its settings and switch between them; the Overview, rain alert and sunrise and sunset themes follow the one you pick. The map button shows the last hour of rain and snow radar around that city. Nothing is fetched until you open it; then Ripple asks [RainViewer](https://www.rainviewer.com) for radar and [OpenStreetMap](https://www.openstreetmap.org/copyright) for tiles covering about 300 km around the city, so both see your IP address and that region. RainViewer's radar is free for personal and educational use.
- AI Assistant answers questions using Groq, OpenRouter, Google Gemini, Ollama or LM Studio. Groq, OpenRouter and Gemini need an API key (Gemini's comes from [Google AI Studio](https://aistudio.google.com/apikey)); Ollama and LM Studio run locally and need none. Pick the provider, model and base URL in its settings.
- Clipboard keeps your clipboard history, images included. Filter by links, images, code, colours or plain text, search within a category, and star items to pin them on top across restarts. Copies an app marks as secret, as password managers do, are left out. On web links with known tracking parameters, **Copy clean link** removes tags such as `utm_source` and `fbclid` from the copy. **Copy** keeps the original URL. The QR button shows a text (up to 2,953 bytes) as a QR code, made on your computer. Use the scan button on an image to open it in Screen Text. Copy the recognized text or a QR code, or open a web link. The image stays on the clipboard until you copy something. Click an item to paste it into the window you were using, or pick several with Paste in order to paste them one after another (Windows, X11 and macOS, where Ripple needs Accessibility access). On Wayland, and in apps that can't be pasted into, the item is copied instead.
- Tasks is a to-do list. The controls under the field set priority, due date and time (the arrows step a day or 30 minutes), and a daily, weekly or monthly repeat. Press a task to edit it. Typing `@` or `[[` links it to a note or another task. Ticking a repeating task brings it back due next time, and the Island reminds you when a task falls due (9:00 for a day without a time), including ones that fell due while Ripple was closed. Tasks can sync with Google Tasks or with Nextcloud Tasks (CalDAV), priority, due date and repeat included. A repeat Ripple can't follow (every 2 weeks, set days) has to be ticked in Nextcloud.
- Calendar shows a month with the picked day's events beside it. Type an event to add it (start with a time, like `09:30 Standup`), and press one to edit it. Events can sync with a Nextcloud calendar (CalDAV). Repeating and multi-day events show on each of their days, except repeat rules Ripple can't follow (such as the last weekday of a month), which show only on the first. Events that ended over a year ago drop out. Edits keep the event's description, alarms and length. A repeating event can be renamed here but only moved in Nextcloud.
- Notes keeps notes in a list beside an editor; a note's first line is its title. The editor previews Markdown as you type, showing raw markup only on the line you're editing. A fenced block with a language (```` ```rust ````, `python`, `sql`, 80 in all) gets syntax colours. Star a note to pin it, and search to filter the list. Type `@` or `[[` to link a note or task, which writes `[[Name]]`; a link opens that note, else the task, else starts a new note. Notes can sync with Nextcloud Notes, set up in the tab's settings.
- Obsidian reads and edits the Markdown notes of a local [Obsidian](https://obsidian.md) vault. Pick the vault's folder in the tab's settings; the tab stays hidden until then. Search finds notes by name or folder, and a `[[link]]` opens the note it names. Edits save to the file once a second, and edits made in Obsidian show while the tab is open. If a note changes in Obsidian while you type in Ripple, Ripple leaves the file alone and offers to load it or keep your text as a new note, `Name (Ripple copy).md`. If the vault can't be reached when Ripple quits, unsaved text goes to `Unsaved notes` in Ripple's settings folder. Hidden files, symbolic links, notes over 1 MB and files that aren't UTF-8 don't open. Ripple can't create, rename or delete vault notes.
- Stremflix shows Continue Watching from [Stremflix-rs](https://github.com/theoneand33/stremflix-rs) when it is open; click a title to resume it. Set `STREMFLIX_RS_API` if Stremflix-rs serves its API elsewhere.
- Settings → General → Hardware refresh sets how often System reads hardware usage, from 0.5 to 5 seconds (default 2). Readings pause when neither System nor its Overview panel is visible.
- System shows CPU, memory, storage, network and battery use, the top apps by CPU and memory, and the three lowest Bluetooth device batteries. It shows each readable GPU's use and, where available, dedicated memory. Windows uses GPU performance counters, macOS uses IOAccelerator, and Linux reads AMD and Intel from sysfs and NVIDIA through `nvidia-smi`. Intel use on Linux is an estimate from time outside the idle state.
- AI Limits shows how much of each coding agent's plan is used and when it resets: Claude Code, Codex, GitHub Copilot, OpenCode Go and Grok Build. Under each limit it forecasts whether your pace so far uses it up before the reset, and when, or says there is not enough data: that takes a tenth of the window (half an hour of 5 hours, 17 hours of a week). For the forecast, Ripple reads the limits every 15 minutes while the tab or its Overview panel is in use and keeps the readings of the current windows on this computer, in `limits.json` beside its settings. It reads the sign-in each CLI already saved. For more accounts, add Claude Code or Codex config folders in its settings; Claude and Codex accounts in CLIProxyAPI's auth folder (`~/.cli-proxy-api` by default) show too. Ripple renews expired Claude Code and Codex tokens with the saved refresh token and writes them back, so the CLI stays signed in.
- Shelf stashes files: drag a file over the Island to drop it in, and drag files back out to use them. Both directions work on macOS, Windows, X11, KDE Plasma and other layer-shell compositors, and GNOME (under XWayland). Select files (Shift or Ctrl/⌘ adds more) and use the folder button or New Folder with Selection to move them into a new folder. Right-click a file and pick Convert To to make a copy in another format: PNG, JPEG, lossless WebP or TIFF for images (animated GIF, WebP and PNG stay animated in PNG and WebP), MP3, M4A, WAV or FLAC for audio, MP4, WebM, GIF or MP3 for video, and PDF for DOCX, ODT, XLSX and PPTX. For images, the same menu resizes a copy to 50% or 25% as PNG, or compresses it at full dimensions to JPEG (quality 75, white background) or lossless WebP. Compression keeps the copy only if it saves space. Use PNG or WebP for animations. Convert Selection To does several at once and lists any that fail. Audio, video, and HEIC on Windows and Linux need [`ffmpeg`](https://ffmpeg.org) (8.1 or later for most phone photos); documents need [LibreOffice](https://www.libreoffice.org). Tracked folders (set in its settings) add each new file once it is fully written, skipping hidden files, unfinished downloads, subfolders, and anything that arrived while Ripple was closed. Ripple never changes a tracked file by itself or syncs it to Nextcloud or Google Drive, but renaming, foldering or moving it on the Shelf acts on the file. The Shelf keeps the newest 100 tracked files.
- Phone transfer moves files between the Shelf and a phone with no app: press the phone button on the Shelf (or Send to Phone in a file's menu) and scan the QR code with a phone on the same network. Received files land in `Downloads/Ripple` and join the Shelf. Folders must be zipped first. A port opens only during a transfer, for the first phone that scans, and closes when you end it, after 5 idle minutes, or after an hour. The connection is plain HTTP, so use a network you trust. Windows may ask to let Ripple through its firewall.
- T3 Code starts an agent thread on a project on one of your T3 devices, with the model, worktree and linked environment you choose.
- Coding Agents lists your running Claude Code, Codex, OpenCode and other agent sessions and whether each is working, idle or waiting on you. Allow or deny permission requests and answer questions on the Island; a new request opens this tab. See [Connecting coding agents](#connecting-coding-agents).
- Pomodoro runs focus rounds and breaks (25 and 5 minutes by default), with an optional long break after every fourth round, plus a timer and stopwatch. Label the timer ("pasta") to see the label on the compact Island. While one runs, the compact Island shows its time beside a ring, and a finished timer stays there until you open the tab. A short sound plays when a phase or the timer ends, unless you turn it off or quiet hours are on.
- Downloads show as a live activity whose ring fills as they progress. On Linux the percent comes from the app's launcher progress (Firefox, Chrome and KDE apps under Plasma, GNOME and others), on macOS from what browsers report to Finder. On Windows, and for Linux apps that report nothing, partial files in Downloads show without a percent.
- Builds show as live activities with their progress, then a green tick or a red cross. Wrap any build command in `ripple build run`, or report from a script. See [Showing builds](#showing-builds).
- Match found: when a multiplayer game pops a match while you're tabbed out, the Island shows it in green with a Show button. It covers Counter-Strike 2, Dota 2, Deadlock, Valorant, Overwatch 2, Marvel Rivals, Apex Legends, Rocket League, Fortnite, Call of Duty and about 20 more on Windows and Linux (X11, or XWayland under GNOME and Plasma: Proton games and Steam's native builds). League of Legends shows its ready check on Windows and macOS with an Accept button. It shows even in quiet hours.
- FPS counter (off by default; Settings → Features) shows the focused game's frame rate and, after 100 frame intervals, its 1% low over the last 10 seconds. It recognises Match found games, Proton's `steam_app_` windows and full screen apps (including non-games). Quiet hours, Hide for apps and full screen rules apply. Ripple doesn't hook or inject into games.
  - Windows counts ETW presents for Direct3D 9–12 and, where drivers report kernel presents, Vulkan and OpenGL. Use an account in **Performance Log Users** (sign in again after joining) or run as administrator. If Windows denies access, Settings explains why.
  - Linux counts completed X Present pixmaps on the focused X11/XWayland window, using server timestamps without extra privileges. Games using other presentation paths, child rendering windows, native Wayland and individual games inside nested gamescope aren't supported.
  - macOS has no public system-wide equivalent for other apps. Metal's HUD runs inside the game.
- Calculator answers as you type (+ - × ÷ ^, % as remainder, and brackets) and converts units and currencies, like `5 km to mi`, `100 °F to C` or `20 usd in eur` (Frankfurter reference rates). Enter keeps a result on the history tape across restarts.
- Stocks shows a watchlist from Yahoo Finance and your portfolio from a [Sure](https://sure.am) server's investment and crypto accounts, converted into one currency (USD by default) at Frankfurter's rates.
- Controls switches Wi-Fi, Bluetooth, mute and Keep Awake (`systemd-inhibit` on Linux, `caffeinate` on macOS), and locks, sleeps, restarts or shuts down the computer (the last two ask for a second press). It also switches the dark theme (Windows, macOS, GNOME and KDE Plasma 6), and Night Light and Do Not Disturb (GNOME and Plasma 6 only). Each display whose brightness can be set gets a slider: built-in panels, Apple monitors on macOS, and DDC/CI monitors on Windows and Linux (with `ddcutil` and I2C access). Each app playing sound gets a volume slider and mute button (Windows and Linux), and you can pick the output device. On macOS, the theme switch asks to control System Events, Bluetooth needs `blueutil`, and Lock sleeps the display.
- Color Picker samples any pixel on screen as HEX, RGB, HSL and OKLCH; press a format to copy it.
- Screen Text: select part of the screen and its text is read (OCR) and copied, using PaddleOCR's PP-OCRv6 small models on your machine (about 30 MB, downloaded on first use). QR codes in the selection show their text with a Copy button, and an Open button for web links. Copy or save the shot as a PNG, or mark it up first with arrows, boxes, text and blur (Undo or Ctrl/Cmd+Z removes the last mark). Blur replaces what it covers, so it can't be undone from the picture. A screenshot shortcut (set in Settings → General) takes a shot without reading it and opens it here.
- Find on screen (in Screen Text): type a word and every place it appears on your displays is boxed, right where it is. Up, Down and Enter step through the matches; copy one line or all of them. The boxes go when you press Escape or close the Island. The text is read on your computer with the same models, from one picture taken when you press the button: after scrolling, use **Read the screen again**. On X11 the boxes need a compositor; without one the matches are only listed. On Wayland the desktop asks once whether Ripple may take screenshots, and macOS asks for Screen Recording.
- Translate turns typed or copied text into one of 16 languages using the AI Assistant's provider. Nothing is sent until you press Translate; then up to 5,000 characters go to the provider named beside the button (Groq unless you pick another).
- Teleprompter scrolls a script near the camera at the words a minute you set. Type or paste it, or copy a note; it is kept across restarts. The Island stays open while it plays, and stops when you pause, change tab, close the Island, or reach the end. With keyboard focus, Space plays and pauses, Up and Down change speed, and Home restarts; the mouse wheel scrolls. On Windows and macOS, Hide from screen capture keeps it out of a shared screen; Linux can't hide it.
- World Clocks shows the time in cities you add, with today's sunrise, sunset and moon phase. Open-Meteo looks each city up.
- Discord shows the voice channel you're in on the desktop app: who is there, speaking or muted. Mute, deafen or leave from the Island; the Overview's Discord Voice widget shows members and a mute button. Discord only lets an app's own testers read voice, so you use your own app: create one in the [Discord Developer Portal](https://discord.com/developers/applications), add `http://127.0.0.1` as an OAuth2 redirect, and paste its client ID and secret into the tab's settings. The tab stays hidden until then.
- Habits tracks daily habits. Only today can be ticked; the previous six days show as history beside each habit's streak.
- Screen Time shows how long each app was in front, today or over 7 days. It is off until you turn it on. It records only the app and its time, never window titles, files or sites, and keeps 8 days in `screentime.json` next to `prefs.json`, outside exports and sync. Time in Ripple, with the screen locked, or after 5 minutes with no input isn't counted. It works on Windows, macOS, X11, and GNOME Wayland with [Window Calls](https://github.com/ickyicky/window-calls); other Wayland desktops don't report the front app. On Linux, a screen locker that doesn't tell systemd-logind (i3lock) counts as no input.
- Plugins shows panels you write in Lua, and their live activities on the compact Island: drop a `.lua` file in the `plugins` folder next to `prefs.json`. See [PLUGINS.md](PLUGINS.md) for the API and how to test a plugin headlessly.

You can reorder and hide tabs in Settings.

### Calls and meetings

Click the call timer or its bubble for controls. **Settings → Features → Call and meeting controls** is on by default. Turning it off keeps Discord's existing voice integration.

| App | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Zoom | Mic | Mic | Mic |
| Microsoft Teams | Mic | Mic | Mic in browser or teams-for-linux |
| Slack huddles | Mic | Mic | Mic |
| Google Meet and other browser meetings | Mic | Mic | Mic |
| FaceTime | — | Mic | — |
| Discord with voice integration | Mute, deafen, leave | Mute, deafen, leave | Mute, deafen, leave |
| Discord without voice integration | Mic | Mic | Mic |

**Mic** means mute or unmute the input in use. It affects every app using that mic and stays set after the call. The meeting's own mute button can show a different state. Ripple shows only the timer if it can't identify one input with a writable mute. Use the meeting app for camera controls and to hang up outside Discord. Teams [retired its desktop control API](https://mc.merill.net/message/MC1266901), and [Zoom's SDK can't control an existing desktop client](https://devforum.zoom.us/t/interfacing-with-the-zoom-desktop-app-macos-and-windows-through-the-sdk/42910).

The timer starts when Ripple detects a known app using a mic through Windows audio sessions, Core Audio (macOS 14.2+) or `pactl` with JSON support (PulseAudio 16+ or PipeWire with PulseAudio compatibility). Web calls appear as **Browser**, including Teams on the web. A mic test or dictation can look like a call. An unrecognized helper or a call that releases the mic can go undetected. Detection runs locally without opening the mic or camera, recording audio, or reading window titles or meeting names.

### Alerts

Ripple alerts you when a charger connects or the battery runs low, when a Bluetooth device connects, disconnects or runs low (20%, 10% and 5%), and when an app starts using your camera or microphone. On Windows, a Bluetooth LE mouse or keyboard stays connected while asleep, so switching one off shows no alert.

VPN alerts (off by default; Settings → Features) show when a VPN connects, changes exit or drops, and the compact Island shows its exit country and IP while it is up. Ripple looks these up on [ipinfo.io](https://ipinfo.io), or on a service you set, falling back to ipinfo.io.

Click a screenshot alert to open the image in its default app. Ripple waits for the file to finish saving. Clipboard-only captures, Screen Text captures, Large Mode and quiet hours produce no alert. **Screenshot alerts** (Settings → Features) are on by default except on macOS, where watching the Desktop can ask for permission. Toggle the setting off and on after changing save folders. On Windows and Linux, any new image in a watched folder can trigger an alert.

- Windows: the Screenshots folder (Pictures\Screenshots, or wherever it was moved), where Win+PrtScn and the Snipping Tool save. Ripple doesn't follow a folder set in the Snipping Tool's own settings, or OneDrive's "save screenshots to OneDrive". Windows 10's Snip & Sketch only copies to the clipboard, so it shows no alert.
- macOS: the folder set in the Screenshot app's Options (Shift+Cmd+5), else the Desktop. Only files macOS marks as screen captures count, so other images saved there show none. The alert shows once macOS writes the file, after its floating thumbnail goes away.
- Linux: Pictures/Screenshots, where GNOME and KDE Spectacle (Plasma 6) save, plus the folders Spectacle and Flameshot are set to save into. Older tools that save straight into Pictures (gnome-screenshot, Spectacle on Plasma 5 unless a folder is set), and tools that ask where to save each time, aren't covered. Ripple makes Pictures/Screenshots if it is missing, so the first screenshot isn't missed.

When the computer goes offline, an Offline live activity shows until it is back (see [The three modes](#the-three-modes)).

On Linux, **Mirror notifications** (Settings → Features) shows other apps' notifications as Island alerts. A single alert can show up to two buttons, such as Reply or Mark read. If there's a verification code, Copy comes first.

Type a reply and press Enter or **Send** when a running app offers an exported `app.` action with `im.reply-with-text` through the [notification portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Notification.html). Ripple keeps the draft in memory and never logs it. A plain **Reply** button runs the app's own action, which may open its composer.

Buttons also work with mako and KDE Plasma versions that expose `InvokeAction`, and with GNOME apps that send GNotification buttons backed by their own `app.` actions. Ordinary freedesktop notifications on GNOME and dunst are display-only. For the separate `inline-reply` extension, use the desktop notification. Only the server can reliably send `NotificationReplied`. Ripple leaves the desktop in charge of notifications, history and Do Not Disturb.

Windows Setup installs an unpackaged app. Even with MSIX/Store packaging, the [Windows notification listener](https://learn.microsoft.com/en-us/windows/apps/develop/notifications/app-notifications/notification-listener) needs a manifest capability and your permission. It can read or dismiss notifications but can't invoke another app's buttons. On macOS, [Notification Center](https://developer.apple.com/documentation/usernotifications/unusernotificationcenter) only lets an app read its own delivered notifications.

Alerts that hold a verification code get a Copy button. Scripts can raise their own alert: `ripple notify "Build passed"`.

Quiet hours hold back alerts that can wait, between set times or while an app is full screen. Water, break, rain, task, event, coding agent and update alerts show once they end, as do plugin, `ripple notify` and mirrored alerts under five minutes old. Downloads and builds don't show. Low battery always shows.

Ripple checks GitHub once a day for a new release; turn this off in Settings → General.

### Settings

Settings open in their own window from the gear button, and changes apply right away. The search box filters settings by name. Settings → General exports settings to a file and imports one back; an incomplete file changes nothing. The file holds your API keys and passwords, so keep it private.

Settings → General → Profiles keeps named sets of settings, like Work and Evening. Each profile has its own tabs and order, Overview tiles, appearance, standby, hiding and quiet hours; everything else, including notes, tasks, files, history, accounts and API keys, is shared. Switch by hand, or give a profile a start time: it runs until the next profile starts, and the first listed wins a tie. A manual switch lasts until the next start. An open Island changes once it closes, and a start missed while Ripple was closed or asleep applies when it runs again.

## Quick start

### Installation

Download the latest release for your platform:

- Windows: the `Setup` `.exe`, which installs Ripple for your account, or the `.zip` to run without installing
- macOS: `.dmg` (Intel and Apple Silicon)
- Linux: `.AppImage` or `.tar.gz`

[Download Latest Release](https://github.com/theoneand33/Ripple/releases)

### First run

1. Launch Ripple. The Island appears at the top of your screen.
2. Hover over it to see Quick Mode, and click it to open Large Mode.
3. Click the gear button on the Overview tab, or Settings in the tray menu, to open Settings.

### Connecting Google Tasks and Google Drive

1. In Google Cloud, enable the Google Tasks API and Google Drive API for the services you want. Configure the OAuth consent screen, add your account as a test user if needed, and create an OAuth client of type **Desktop app**.
2. Open **Settings → Tasks** or **Settings → Shelf**. Under **Accounts → Advanced · Google OAuth**, enter the desktop client ID and client secret. Both tabs use these settings for new sign-ins. This build has a placeholder Ripple client ID, so you need your own.
3. Click **Connect Google Tasks** or **Connect Google Drive**, choose an account in your browser and grant access. Run Ripple and the browser on the same computer for the temporary loopback redirect. Repeat in the other tab if you want both services. You can choose different accounts.
4. Open the corresponding Island tab to sync. Switching accounts uploads the tab’s existing local items to the newly selected account. Choose a saved account in that tab’s **Accounts** section to switch back. Notes and Calendar use Nextcloud only.

**Google Tasks** uses the first list unless you enter a list name. Google stores the due date. Ripple keeps priority, time and repeat in a final task notes line such as `Ripple: !! 17:00 every:week`. Leave this line in place when editing notes in Google. Tick a repeating task in Ripple to create its next occurrence.

**Google Drive** uses only `drive.file`. Ripple creates a **Ripple Shelf** folder and syncs its own uploads. Two files can share a name. Removing a synced file from the Shelf moves it to Drive’s trash. Native Google documents, subfolders and automatically tracked files stay out of sync.

Ripple stores refresh tokens in `prefs.json`. Settings exports omit Google tokens and the desktop client secret. After importing, enter the secret again and reconnect each Google service.

### Connecting T3 Code

In Settings, add a device under T3 Code Devices with a name, URL, and bearer token. For linked environments, Ripple signs in to the device's `/mcp` endpoint and caches the 30-day token in `t3-mcp-tokens.json` next to the settings file, so it doesn't register a new client on every launch.

### Connecting coding agents

The Coding Agents tab learns about sessions from a hook: `ripple hook <agent>` reads the agent's hook event as JSON on stdin. For a permission request it waits for your answer on the Island, then prints the decision. If Ripple isn't running, or the agent's hook timeout passes, the agent asks in its terminal as usual. Session files go in an `agents` folder next to `prefs.json`.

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

Claude Code's questions (AskUserQuestion) arrive through `PermissionRequest` and show as choices. Codex has no hook for questions, so answer those in Codex.

OpenCode: copy [`integrations/opencode/ripple.ts`](integrations/opencode/ripple.ts) to `~/.config/opencode/plugins/`. It reports sessions and permission requests; answer OpenCode's questions in OpenCode.

Any other agent: run `ripple hook <name>` from its hooks with Claude Code's JSON fields (`session_id`, `cwd`, `hook_event_name`, `prompt`, `tool_name`, `tool_input`, `last_assistant_message`). For `PermissionRequest`, it prints `{"hookSpecificOutput": {"decision": {"behavior": "allow"}}}` or `"deny"`, or nothing when it has no answer.

### Showing builds

`ripple build` is a hook for any build script or tool. The simplest way wraps the command:

```bash
ripple build run -- cargo build --release
ripple build run --name Website -- npm run build
```

The Island shows the build until the command exits, then whether it passed (for 5 seconds) or failed (30 seconds, or until a build with the same name starts). `ripple build run` exits with the command's exit code, so it fits in a Makefile, npm script or CI step. The name is the folder's by default, so give different commands in one folder a `--name` each. If `ripple` itself is killed, the Island drops the build within about 10 seconds, though the command may keep running.

From a script, report each step yourself:

```bash
ripple build start "My app"   # the name is optional: the folder's by default
ripple build progress 40      # percent, 0 to 100
ripple build pass             # or: fail, or cancel to show no result
```

- A script run by `ripple build run` can call `ripple build progress` to add a percent. The exit code still decides the result.
- These commands act on the build of the folder they run in. Pass `--id ID`, or set `RIPPLE_BUILD_ID`, when a script changes folder or runs several builds at once.
- They exit 0 even when Ripple isn't running or can't show the build, so they never break it. Only a wrong command line fails, with 2.
- Begin each build with `start`. A `progress` sent while the last result still shows counts as late and is ignored.
- A script's build that reports nothing for an hour is dropped.
- A command is run directly, not by a shell. For pipes or shell built-ins, wrap a shell: `ripple build run -- sh -c "…"`, or `cmd /c "…"` on Windows.
- On Windows, a terminal doesn't wait for `ripple.exe`, since it is a GUI app. Batch files wait. In PowerShell, pipe it: `ripple build run -- npm run build | Out-Host`, then read `$LASTEXITCODE`.
- If `ripple` isn't on your PATH, use its full path: `/Applications/Ripple.app/Contents/MacOS/Ripple` on macOS, or the `.AppImage` on Linux.

Each build is a file in a `builds` folder next to `prefs.json`. Nothing is sent over the network.

## How to use

### The three modes

Still Mode is the compact idle state; with standby on, the Island rests in Quick Mode instead. Quick Mode appears on hover and shows the time, weather and battery, or the current track. Large Mode opens on click and shows every tab.

When the internet drops, an Offline live activity shows beside the time; press it to open Controls. Ripple asks the OS rather than sending anything. Windows and NetworkManager (`nmcli`) test the internet itself. macOS, and Linux without NetworkManager, only know whether there is a route out, so they miss the case where Wi-Fi is up but the internet is down.

### Chatting with the AI Assistant

Ask a follow-up under the answer. Ripple sends up to 10 earlier questions and answers (16,000 characters) with it. The conversation lives in memory only; New chat or quitting clears it.

### Switching tabs

- Arrow keys or the mouse wheel move between tabs.
- Ctrl + 1 to 8 jumps to a tab, and Ctrl + 9 to the last one (Cmd on macOS).
- With a tab bar button focused, type a tab's name to jump to it. Letters typed within a second add up, so `ca` picks Calendar.

## Build and development

### Prerequisites

- Rust 1.99 or newer, the version Rune pins
- Linux: `libxkbcommon` and `wayland` development packages (`sudo apt-get install libxkbcommon-dev libwayland-dev`, or `sudo dnf install libxkbcommon-devel wayland-devel`)
- Windows: the Visual Studio C++ build tools
- macOS: Xcode Command Line Tools

At runtime on Linux, Ripple uses `playerctl` for now playing and media keys, `bluetoothctl` for Bluetooth, `pactl` (PulseAudio 16+ or PipeWire) for the microphone check, app volumes and output picker, `fuser` for the camera check, `ddcutil` for external monitor brightness, and the first of `pw-play`, `paplay`, `aplay` or `canberra-gtk-play` that works for the timer sound. It runs on X11 or XWayland. On Wayland, closing the Island hands focus back through `busctl`: by a KWin script on KDE Plasma, and on GNOME only with the [Window Calls](https://github.com/ickyicky/window-calls) extension. Global hotkeys on Wayland go through the desktop portal (KDE Plasma 6 and GNOME 48+), which may ask to allow them, may assign different keys than you recorded, and doesn't say which program holds a taken shortcut. Ripple writes a hidden `io.github.theoneand33.Ripple.desktop` to `~/.local/share/applications` so the portal recognizes it.

### Run

```bash
git clone https://github.com/theoneand33/Ripple.git
cd Ripple
cargo run
```

Settings are saved in `prefs.json` in the app's config folder: `~/.config/Ripple` on Linux, `%APPDATA%\Ripple` on Windows, `~/Library/Application Support/Ripple` on macOS.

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

- [TopMyster](https://github.com/TopMyster) for the original project

## Screenshots

*Windows, macOS and Linux — Download progress on the compact Island.*

<img src="docs/screenshots/pill-download.webp" alt="Download ring at 42 percent" width="336">

*Windows — Overview with music playing.*

![Overview with playback controls](docs/screenshots/windows-overview-playing.webp)

*macOS — Calendar with upcoming events.*

![Calendar showing scheduled events](docs/screenshots/macos-calendar-events.webp)

*Linux — Weather forecast.*

![Weather tab with current conditions and the forecast](docs/screenshots/linux-weather.webp)
