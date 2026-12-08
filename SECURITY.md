# Security Policy

Because AetherInstall extracts untrusted archives and creates executable symlinks / `.desktop` files, archive safety is a core security boundary.

## Built-in Protections

- **Path Traversal Blocking**: All tar and zip entry paths are validated to reject `..`, root paths (`/`), and Windows prefixes before writing to disk.
- **Symlink Escape Prevention**: Absolute symlinks and relative symlinks escaping the extraction root are blocked during unpacking.
- **Home-scoped Removal**: Uninstall and snapshot pruning refuse to delete any directory outside `$HOME`.
- **Explicit Confirmation**: Archives containing only source trees or build scripts (`install.sh`, `Makefile`, `PKGBUILD`) are never executed automatically.

## Reporting a Vulnerability

Please open a private security advisory on GitHub (`github.com/zSnowww/AetherInstall/security/advisories`) or contact the maintainer directly before public disclosure.
