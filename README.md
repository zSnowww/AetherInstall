<p align="center">
  <img src="assets/logo.svg" alt="AetherInstall Logo" width="120" height="120" />
</p>

<h1 align="center">AetherInstall</h1>

<p align="center">Portable application installer, batch importer, and rollback manager for Linux. Written in Rust with GTK4 and Libadwaita.</p>

## Screenshots

<p align="center">
  <img src="docs/screenshots/installer.png" alt="AetherInstall package inspection dialog showing version diff and SHA-256" width="520" height="360" />
</p>

<p align="center">
  <img src="docs/screenshots/manager.png" alt="AetherInstall installed apps manager with history, GitHub linking, and uninstall actions" width="680" />
</p>

<p align="center">
  <img src="docs/screenshots/batch.png" alt="AetherInstall batch import window with local, GitHub, and URL sources" width="580" />
</p>

## What it does

A `.tar.gz` or `.zip` download on Linux can contain a precompiled desktop app, a source tree with a `Makefile`, or plain files. AetherInstall opens those archives before touching your system, identifies what is inside, and lets you install, update, extract, or roll back without running shell scripts by hand.

What ships in `v0.1.0`:

- Single-pass streaming inspection for `.tar.gz`, `.tar.xz`, `.tar.zst`, `.tar.bz2`, `.tar`, `.zip`, and `.AppImage` using `flate2` (`zlib-rs`), `xz2`, `zstd`, `bzip2`, `tar`, and `zip`.
- Version extraction from `product.json`, `package.json`, `VERSION`, or filename SemVer, compared against existing installs in SQLite or `~/.local/share` (`New`, `Update`, `Same`, `Downgrade`).
- Path-traversal and symlink-escape blocking during extraction, SHA-256 hashing on every inspected package, and `SHA256SUMS` / `.sha256` verification when installing from GitHub Releases.
- Atomic directory swaps that move the previous version into `~/.local/share/aether-install/snapshots/` (keeping the last 3 snapshots for one-click rollback) while preserving customized `.desktop` entries.
- `.DirIcon`, SVG, and PNG extraction from `.AppImage` files for desktop launchers.
- SQLite registry (`apps`, `snapshots`, `history`) in `~/.local/share/aether-install/registry.db`, a per-app history and rollback snapshot dialog in the GUI, and `scan` to adopt existing portable apps already sitting in `~/.local/share`.
- AppImage Type-2 version probing (`.desktop`, AppStream metainfo, `package.json`) with manual version editing (`set-version` or the inline metadata popover) when an AppImage omits version metadata.
- Drag-and-drop onto the window, multi-file and folder batch installs, declarative `aether-bundle.json` / `.txt` import and export, and direct installs or updates from `owner/repo` on GitHub Releases.

## Workspace layout

```text
AetherInstall/
├── crates/
│   ├── aether-core/   # Inspection, extraction, rollback, SQLite, XDG, GitHub API, app scanner
│   ├── aether-cli/    # Scriptable CLI (aether-install-cli)
│   └── aether-gui/    # Native GTK4 + Libadwaita desktop app (aether-install)
├── assets/            # App icon SVG and embedded GTK4 stylesheet
├── packaging/         # .desktop entry, AUR PKGBUILD, Flatpak manifest
└── DESIGN.md          # Visual direction, WCAG contrast palette, and UI dials
```

## Build requirements

- Rust toolchain (edition 2024)
- `gtk4` (>= 4.14)
- `libadwaita` (>= 1.5)
- `sqlite` (`libsqlite3`)

Arch Linux:

```bash
sudo pacman -S gtk4 libadwaita sqlite
```

Debian / Ubuntu:

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev libsqlite3-dev pkg-config
```

## Build and install

```bash
git clone https://github.com/zSnowww/AetherInstall.git
cd AetherInstall
cargo build --release

install -Dm755 target/release/aether-install ~/.local/bin/aether-install
install -Dm755 target/release/aether-install-cli ~/.local/bin/aether-install-cli
install -Dm644 packaging/aether-install.desktop ~/.local/share/applications/aether-install.desktop
install -Dm644 assets/icons/hicolor/scalable/apps/com.aether.AetherInstall.svg ~/.local/share/icons/hicolor/scalable/apps/com.aether.AetherInstall.svg
update-desktop-database ~/.local/share/applications
gtk-update-icon-cache -f ~/.local/share/icons/hicolor 2>/dev/null || true
```

### Opt-in MIME registration

AetherInstall leaves your default archive associations alone until you ask for them:

```bash
# Register AppImage only
aether-install-cli register-mime

# Register AppImage and .tar.* archives
aether-install-cli register-mime --include-archives
```

## Usage

### Desktop app (`aether-install`)

- Run `aether-install` with no arguments to open the app manager, drop packages or folders onto the window, scan existing portable apps, or trigger rollbacks.
- Pass one archive (`aether-install ~/Downloads/MyApp.tar.gz`) to open the package inspection and install dialog.
- Pass multiple archives or a `.json` bundle (`aether-install pkg1.tar.gz pkg2.AppImage`) to open the batch installer.

### CLI (`aether-install-cli`)

```bash
# Inspect without modifying disk (prints detected binary, version diff, and SHA-256)
aether-install-cli inspect ~/Downloads/MyApp.tar.gz

# Install or atomically update (creates a rollback snapshot first)
aether-install-cli install ~/Downloads/MyApp.tar.gz

# List apps, inspect snapshots, or roll back
aether-install-cli list
aether-install-cli snapshots my-app
aether-install-cli rollback my-app

# Link a GitHub repo, set version manually, check updates, or install from GitHub/URL
aether-install-cli set-repo my-app owner/repo
aether-install-cli set-version my-app 1.2.3
aether-install-cli check-updates
aether-install-cli install-remote BurntSushi/ripgrep

# Discover and adopt already-installed portable apps in ~/.local/share
aether-install-cli scan
aether-install-cli scan --adopt

# Batch install multiple files, a whole directory, or a manifest
aether-install-cli batch-install ~/Downloads/App1.tar.gz ~/Downloads/App2.AppImage
aether-install-cli batch-install ~/Downloads/portable-apps/
aether-install-cli export aether-bundle.json
aether-install-cli import aether-bundle.json

# Remove an app cleanly
aether-install-cli uninstall my-app
```

Example `aether-bundle.json`:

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

GNU General Public License v3.0 (`GPL-3.0-only`). See [LICENSE](LICENSE).
