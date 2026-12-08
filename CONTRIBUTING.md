# Contributing to AetherInstall

Contributions, bug reports, and distro packaging improvements are welcome.

## Development Setup

```bash
# Run unit tests (aether-core)
cargo test --workspace

# Check formatting & lints
cargo fmt --all -- --check
cargo clippy --workspace --all-targets

# Run GUI locally against a sample package
cargo run -p aether-gui -- /path/to/package.tar.gz

# Run CLI locally
cargo run -p aether-cli -- inspect /path/to/package.tar.gz
```

## Pull Request Guidelines

1. Keep `aether-core` free of GUI dependencies so it stays reusable across CLI, GTK4, and future frontends.
2. Add unit tests for archive parsing, version comparison, SQLite migrations, or path-safety edge cases.
3. Never weaken archive path-traversal or symlink-escape checks.
4. Keep commits focused and descriptive.
