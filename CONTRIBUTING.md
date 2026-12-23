# Contributing

Bug reports, fixes, features, documentation, themes, and ideas are all welcome. If you would like to add a feature, make an issue about it. If you would like to contribute code, make a pull request.

## Build and development

### Prerequisites

- Rust 1.99 or newer, the version Rune pins
- Linux: `libxkbcommon` and `wayland` development packages (`sudo apt-get install libxkbcommon-dev libwayland-dev`, or `sudo dnf install libxkbcommon-devel wayland-devel`)
- Windows: the Visual Studio C++ build tools
- macOS: Xcode Command Line Tools

Ripple also calls some command-line tools at runtime on Linux; see [Linux requirements](docs/GUIDE.md#linux-requirements).

### Run

```bash
git clone https://github.com/theoneand33/Ripple.git
cd Ripple
cargo run
```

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
