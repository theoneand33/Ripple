<div align="center">

# Ripple

Dynamic Island, but for everyone.

Ripple is a native desktop app for Windows, Linux, and macOS, written in Rust with [Rune](https://github.com/anomalyco/rune). It puts a Dynamic Island-style bar at the top of your screen with notifications, widgets, and an AI assistant, and stays compact until you hover over it or click it.

[![License](https://img.shields.io/badge/License-MIT-green)](LICENSE)
[![Version](https://img.shields.io/github/v/release/theoneand33/Ripple?label=Version&color=blue)](https://github.com/theoneand33/Ripple/releases/latest)

https://github.com/user-attachments/assets/44171a15-ad2e-4f5f-989c-26578ba98882

</div>

## Features

- **Island**: follows you across desktops and monitors, fits the MacBook notch, and can hide for chosen apps or while you share your screen.
- **Everyday**: Search, Overview, Weather with a rain map, Calculator, World Clocks, Stocks, Translate, and system controls for Wi-Fi, volume and brightness.
- **Planning**: Tasks, Calendar, Notes, Obsidian vaults, Habits, Pomodoro and Screen Time. Sync with Nextcloud, or Google Tasks for tasks.
- **Files and screen**: clipboard history, a Shelf that holds and converts files and sends them to your phone, text recognition, screenshot markup and a color picker.
- **AI and coding**: an assistant (Groq, OpenRouter, Google Gemini, Ollama or LM Studio), coding agent sessions and plan limits, T3 Code, and build progress.
- **Media and games**: now playing with synced lyrics, Discord voice, match alerts and an FPS counter.
- **Alerts**: battery, Bluetooth, calls, camera and mic use, downloads, VPN, and your own scripts with `ripple notify "text"`.
- **Plugins**: write your own panels in Lua. See [PLUGINS.md](PLUGINS.md).

Some features differ by platform. The [guide](docs/GUIDE.md) covers each one, its limits, and what it sends over the network.

## Install

[Download the latest release](https://github.com/theoneand33/Ripple/releases/latest):

- Windows: the `Setup` `.exe`, or the `.zip` to run without installing
- macOS: `.dmg` (Intel and Apple Silicon)
- Linux: `.AppImage` or `.tar.gz` (some features need [extra tools](docs/GUIDE.md#linux-requirements))

## Use

Hover over the Island for a quick look, and click it to open every tab. Arrow keys or the mouse wheel move between tabs. The gear on the Overview tab, or Settings in the tray menu, opens Settings, where you can reorder and hide tabs.

Some features need setup first:

- [Google Tasks and Google Drive](docs/GUIDE.md#connecting-google-tasks-and-google-drive)
- [T3 Code](docs/GUIDE.md#connecting-t3-code)
- [Coding agents](docs/GUIDE.md#connecting-coding-agents)
- [Build progress](docs/GUIDE.md#showing-builds)

## Screenshots

*Windows, macOS and Linux — Download progress on the compact Island.*

<img src="docs/screenshots/pill-download.webp" alt="Download ring at 42 percent" width="336">

*Windows — Overview with music playing.*

![Overview with playback controls](docs/screenshots/windows-overview-playing.webp)

*macOS — Calendar with upcoming events.*

![Calendar showing scheduled events](docs/screenshots/macos-calendar-events.webp)

*Linux — Weather forecast.*

![Weather tab with current conditions and the forecast](docs/screenshots/linux-weather.webp)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) to build Ripple, run its tests, and send changes.

## License

Ripple is open source under the [MIT License](LICENSE).

## Credits

- [TopMyster](https://github.com/TopMyster) for the original project
