# Changelog

## [Unreleased]

### Fixed
- Tar extraction now follows links already on disk before writing, so a crafted archive can't chain symlinks to write outside the extraction folder.

## [0.1.0] - 2026-12-08

### Added
- `aether-core`: Single-pass streaming inspection for `.tar.gz`, `.tar.xz`, `.tar.zst`, `.tar.bz2`, `.tar`, `.zip`, and `.AppImage`.
- Smart app / source / plain archive classification and SemVer extraction (`product.json`, `package.json`, `VERSION`, filename) with version comparison (`New`, `Update`, `Same`, `Downgrade`).
- Strict path-traversal and symlink-escape protection during extraction.
- Atomic directory swaps with automatic rollback snapshots (retaining last 3 versions) and `.desktop` preservation.
- SQLite registry (`apps`, `snapshots`, `history` tables) in `~/.local/share/aether-install/registry.db`.
- GitHub Releases API update checker.
- `aether-cli`: Full scriptable CLI (`inspect`, `install`, `extract`, `list`, `snapshots`, `rollback`, `history`, `uninstall`, `set-repo`, `check-updates`, `register-mime`).
- `aether-gui`: Native GTK4 + Libadwaita double-click installer dialog and installed apps/rollback manager.
- Packaging files for XDG `.desktop`, Arch AUR (`PKGBUILD`), and Flatpak starter manifest.
