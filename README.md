# Stickly (`stickly-linux`)

**Lightweight, open-source sticky notes and calendar workspace for Ubuntu Linux.**

Built natively with **Rust**, **GTK4**, and **SQLite**, Stickly lives in [`ubuntu-sticky-notes/`](ubuntu-sticky-notes/).

Current version: **`0.7.0`** • Target OS: **Ubuntu 24.04 LTS+** (GTK ≥ 4.10) • License: **GPL-3.0-or-later**

---

## Quick Overview

- **Floating Sticky Notes**: Borderless, rounded, resizable windows in 6 pastel colours (Yellow, Blue, Green, Pink, Purple, White).
- **Four Note Types**: **Text Notes** (rich formatting toolbar & hyperlinks), **List Notes** (bullet/numbered), **Checklist Notes** (auto-grouped completed items preserving pending order), and **Calendar Notes** (schedules, recurrence, popup reminders, statuses).
- **Unified Workspace**: Manage **Scheduled**, **Calendar / Day**, notes by type, and **Settings** (System/Light/Dark theme, 12h/24h time, date format, backup/restore, autostart).
- **Optional Google Calendar Sync**: Real OAuth 2.0 + PKCE with tokens stored securely in **Linux Secret Service** (`org.freedesktop.secrets` D-Bus / GNOME Keyring, never in SQLite), automatic token refresh, primary-calendar sync (`-30` to `+180` days), **Google** badge on synced rows, and **Sync** / **Sync Now** controls. Outlook OAuth sign-in is also wired up (Outlook event sync is not yet implemented).
- **Desktop Integration**: Ubuntu `.deb` and `.AppImage` packages, `StatusNotifierItem` tray icon, hardened XDG autostart, and JSON backup/restore (v1/v2/v3 compatible).

---

## Quick Start (Ubuntu 24.04 LTS)

### Install Prebuilt Package
Download `stickly_0.7.0_amd64.deb` (or the `.AppImage`) from [**GitHub Releases**](https://github.com/chhitiz-dev/stickly-linux/releases):

```bash
sudo apt update
sudo apt install ./stickly_0.7.0_amd64.deb
```

### Build & Test from Source

```bash
sudo apt update
sudo apt install -y build-essential pkg-config libgtk-4-dev libdbus-1-dev dpkg-dev desktop-file-utils

cd ubuntu-sticky-notes
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run
```

---

## Repository Layout

| Path | Description |
| :--- | :--- |
| [`ubuntu-sticky-notes/`](ubuntu-sticky-notes/) | Native Rust + GTK4 + SQLite desktop application |
| [`ubuntu-sticky-notes/README.md`](ubuntu-sticky-notes/README.md) | Full user guide, OAuth setup, shortcuts, packaging, and troubleshooting |
| [`ubuntu-sticky-notes/packaging/ubuntu/`](ubuntu-sticky-notes/packaging/ubuntu/) | Ubuntu `.deb` and `.AppImage` build scripts and desktop entry |
| [`.github/workflows/`](.github/workflows/) | CI checks (`fmt`, `clippy`, `test`, `.deb` packaging) |

For full documentation—including optional Google/Outlook OAuth environment variables, Secret Service troubleshooting, and packaging instructions—see **[`ubuntu-sticky-notes/README.md`](ubuntu-sticky-notes/README.md)**.

## License

Free, open-source software under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. See [`ubuntu-sticky-notes/LICENSE`](ubuntu-sticky-notes/LICENSE).
