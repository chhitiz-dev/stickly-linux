# Contributing to Stickly

Thank you for helping improve **Stickly** (`stickly-linux`)!

## Scope & Design Principles

Stickly is intentionally minimal and lightweight:
- Native **Rust + GTK4 + SQLite** desktop sticky notes for Ubuntu Linux.
- No cloud sync, user accounts, AI features, image uploads, analytics, or complex project-management dashboards.
- Keep memory footprint, startup time, and dependencies minimal.

Please open an issue before adding new dependencies or large UI changes.

## Local Setup (Ubuntu 24.04 LTS / GTK ≥ 4.10)

```bash
sudo apt update
sudo apt install -y build-essential pkg-config libgtk-4-dev libdbus-1-dev dpkg-dev desktop-file-utils
git clone https://github.com/chhitiz-dev/stickly-linux.git
cd stickly-linux
```

## Development Checks

Every pull request must pass formatting, Clippy, unit tests, and packaging validation:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --features x11 -- -D warnings
cargo test
desktop-file-validate packaging/ubuntu/io.github.stickly.desktop
```

## Pull Request Workflow

1. Fork `stickly-linux` and create a feature branch from `main`.
2. Keep commits focused and well-scoped.
3. Run the checks above and test UI changes on an Ubuntu GNOME session (noting Wayland vs X11 behavior where relevant).
4. Update `CHANGELOG.md` under `[Unreleased]` for user-visible changes.
5. Submit a Pull Request referencing any related issue.

## Licensing

By contributing to `stickly-linux`, you agree that your contributions will be licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)** as specified in [`LICENSE`](LICENSE).
