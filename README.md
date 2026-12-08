<p align="center">
  <img src="assets/logo.svg" alt="AetherInstall Logo" width="120" height="120" />
</p>

<h1 align="center">AetherInstall</h1>

<p align="center"><strong>Universal portable application installer, batch importer & rollback manager for Linux.</strong></p>

Double-click any `.tar.gz`, `.tar.xz`, `.tar.zst`, `.tar.bz2`, `.tar`, `.zip`, or `.AppImage` package and get a native GTK4/Libadwaita dialog that inspects the contents in a single pass, compares versions against what you already have installed, creates an automatic rollback snapshot, and integrates cleanly with your desktop (`.desktop` entry + `~/.local/bin` symlink + SQLite registry).

Built in **Rust** for the Aether ecosystem.

## Why AetherInstall?

Portable Linux archives aren't standardized installers — a `.tar.gz` might hold a precompiled Electron/Rust/Go app, a source tree with a `Makefile`, or plain documents. AetherInstall solves that cleanly:

- **Single-pass streaming inspection** (`flate2/zlib-rs`, `xz2`, `zstd`, `bzip2`, `tar`, `zip`): detects executables, icons, build scripts, and version metadata (`product.json`, `package.json`, `VERSION`, filename SemVer) without decompressing large archives twice.
- **Smart version comparison**: distinguishes **New install**, **Update (`v2.6.0 → v2.7.0`)**, **Same version (Reinstall)**, and **Downgrade** against both the SQLite registry and existing `~/.local/share` / `.desktop` installations.
- **Safe extraction & SHA-256 verification**: blocks zip-slip / tar-slip (`..`, absolute paths, escaping symlinks) before writing to disk, computes SHA-256 on every package, and automatically verifies `SHA256SUMS` / `.sha256` assets on GitHub Releases.
- **AppImage icon extraction**: extracts embedded `.DirIcon` / SVG / PNG icons from AppImages automatically for crisp desktop & launcher integration.
- **Auto-discovery & adoption**: scans existing portable apps in `~/.local/share` and adopts them into the SQLite registry without moving their files.
- **Drag & Drop + 1-click GitHub installs/updates**: drop packages, folders, or manifests straight onto the window, or install/update directly from `owner/repo` or HTTPS URLs.
- **Atomic swap + automatic Rollback**: moves previous versions into timestamped snapshots (`~/.local/share/aether-install/snapshots/`) and keeps the last 3 versions for one-click rollback. Preserves customized `.desktop` entries (icons, flags) on update.
- **SQLite registry & audit history**: tracks installed apps, snapshots, linked GitHub repos, and full action history in `~/.local/share/aether-install/registry.db`.
- **GitHub Releases update checker**: link any app to `owner/repo` and check for newer Linux releases.
- **Batch import & export**: install multiple archives/folders at once or import a portable `aether-bundle.json` / `.txt` manifest mixing local files, HTTPS URLs, and `github:owner/repo` entries.
- **Native GTK4 + Libadwaita GUI + Scriptable CLI**: instant startup, low memory footprint, Wayland-native, zero WebView overhead.

## Workspace Architecture

```text
AetherInstall/
├── crates/
│   ├── aether-core/   # Inspection, safe extraction, atomic install/rollback, SQLite, XDG, GitHub API
│   ├── aether-cli/    # Scriptable CLI binary (aether-install-cli)
│   └── aether-gui/    # Native GTK4 + Libadwaita GUI binary (aether-install)
├── assets/            # Embedded GTK4 stylesheet
└── packaging/         # .desktop entry, AUR PKGBUILD, Flatpak manifest
```

## Requirements

- Rust toolchain (`rustc` / `cargo`, edition 2024)
- `gtk4` (>= 4.14)
- `libadwaita` (>= 1.5)
- `sqlite` (`libsqlite3`)

On Arch Linux:

```bash
sudo pacman -S gtk4 libadwaita sqlite
```

On Debian / Ubuntu:

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev libsqlite3-dev pkg-config
```

## Build & Install

```bash
git clone https://github.com/zSnowww/AetherInstall.git
cd AetherInstall
cargo build --release

# Install binaries locally
install -Dm755 target/release/aether-install ~/.local/bin/aether-install
install -Dm755 target/release/aether-install-cli ~/.local/bin/aether-install-cli
install -Dm644 packaging/aether-install.desktop ~/.local/share/applications/aether-install.desktop
install -Dm644 assets/icons/hicolor/scalable/apps/com.aether.AetherInstall.svg ~/.local/share/icons/hicolor/scalable/apps/com.aether.AetherInstall.svg
update-desktop-database ~/.local/share/applications
gtk-update-icon-cache -f ~/.local/share/icons/hicolor 2>/dev/null || true
```

### Opt-in MIME Registration

AetherInstall does **not** hijack archive MIME associations behind your back. When you're ready:

```bash
# Register for AppImage only
aether-install-cli register-mime

# Or also register for .tar.gz / .tar.xz / .tar.zst / .tar.bz2 / .tar
aether-install-cli register-mime --include-archives
```

## Usage

### GUI (`aether-install`)

- Open **AetherInstall** with no arguments to launch the **Installed Apps & Rollback Manager**.
- Pass any archive or double-click it from your file manager to open the **Package Installer & Updater Dialog**:

```bash
aether-install ~/Downloads/MyApp-v2.7.0-linux-x64.tar.gz
```

### CLI (`aether-install-cli`)

```bash
# Inspect without touching disk
aether-install-cli inspect ~/Downloads/MyApp.tar.gz

# Install or atomically update (creates rollback snapshot automatically)
aether-install-cli install ~/Downloads/MyApp.tar.gz

# List installed apps & rollback snapshots
aether-install-cli list
aether-install-cli snapshots my-app

# Roll back to previous version
aether-install-cli rollback my-app

# Link a GitHub repository, check updates, or install directly from GitHub/URL
aether-install-cli set-repo my-app owner/repo
aether-install-cli check-updates
aether-install-cli install-remote BurntSushi/ripgrep

# Discover & adopt already-installed portable apps into SQLite
aether-install-cli scan
aether-install-cli scan --adopt

# Batch install multiple archives or an entire directory
aether-install-cli batch-install ~/Downloads/App1.tar.gz ~/Downloads/App2.AppImage
aether-install-cli batch-install ~/Downloads/portable-apps/

# Import / export a declarative bundle manifest (.json or .txt)
aether-install-cli export aether-bundle.json
aether-install-cli import aether-bundle.json

# Uninstall cleanly
aether-install-cli uninstall my-app
```

#### Example `aether-bundle.json`

```json
{
  "schema_version": 1,
  "packages": [
    { "name": "Antigravity IDE", "path": "~/Downloads/Antigravity-IDE.tar.gz" },
    { "name": "Ripgrep", "github": "BurntSushi/ripgrep" },
    { "name": "Custom Tool", "url": "https://example.com/tool-linux-x86_64.tar.gz" }
  ]
}
```

## License

Licensed under the **GNU General Public License v3.0** (`GPL-3.0-only`). See [LICENSE](LICENSE).
