# Stickly (`stickly-linux`)

**Lightweight, open-source sticky notes application for Ubuntu Linux.**

Built natively with **Rust**, **GTK4**, and **SQLite**, Stickly behaves like traditional physical desktop sticky notes—fast startup, low memory usage, zero cloud dependencies, and zero productivity-dashboard bloat.

---

## Screenshots

| Floating Sticky Notes | Notes Manager |
| :---: | :---: |
| ![Floating Sticky Notes](assets/screenshots/floating-notes.svg) | ![Notes Manager](assets/screenshots/notes-manager.svg) |

*(Vector UI previews matching Stickly's GTK4 stylesheet; live Ubuntu desktop screenshots can be dropped into `assets/screenshots/`.)*

---

## Features

- **Physical Sticky-Note Windows**: Small, borderless, rounded, resizable windows draggable anywhere on the desktop (`GtkWindowHandle`).
- **Six Pastel Colours**: Yellow, Blue, Green, Pink, Purple, and White.
- **Three Note Types (with lossless conversion)**:
  - **Normal Text Notes**: Clean writing surface with optional title, auto-revealing formatting toolbar (`H1`, `H2`, `B`, `I`, `U`, `Link`), standard shortcuts (`Ctrl+Alt+1`/`2`, `Ctrl+B`, `Ctrl+I`, `Ctrl+U`, `Ctrl+K`, `Ctrl+Z`, `Ctrl+Y`, `Ctrl+A`, `Ctrl+C`, `Ctrl+V`), safe hyperlink validation/auto-linking (`Ctrl+Click` to open), high-contrast cursor & selection across all themes, and debounced auto-save.
  - **List Notes**: Bullet or numbered lists without checkboxes, keyboard navigation (`Up`/`Down`, `Enter`, `Backspace`/`Delete` on empty item), inline editing, and `Alt+Up`/`Alt+Down` reordering.
  - **Checklist Notes**: Line-by-line items with checkboxes, inline editing, item deletion, `Alt+Up`/`Alt+Down` reordering (preserving focus), automatic bottom grouping of completed items, and unticking back to original pending order (`original_position`).
- **Quick Creation & Conversion**: 3-type creation bar in Notes Manager, tray menu actions (`Ctrl+Shift+L` for new List Note), and in-place conversion between all three types with confirmation dialogs when formatting or checked states change.
- **Window Management & Restoration**: Pin/unpin, minimize/restore, hide from desktop without deleting (stays alive in the tray), archive/restore, delete with confirmation, and automatic restoration of previously open notes on restart.
- **Desktop Integration**: Ubuntu Application Menu launcher, `StatusNotifierItem` system tray menu, hardened launch at Ubuntu login (`~/.config/autostart/` with self-repair and `~/.local/share/stickly/startup.log`), and local JSON backup export/restore (v1 & v2 compatible).
- **100% Local & Private**: All notes live locally in `$XDG_DATA_HOME/stickly/stickly.db` (`~/.local/share/stickly/stickly.db`). No accounts, telemetry, or cloud sync.

---

## Installation

### Option 1: Ubuntu DEB Package (Recommended)

Normal Ubuntu users do **not** need Rust, Cargo, or developer tools:

1. Download `stickly_<version>_amd64.deb` from the [**GitHub Releases**](https://github.com/chhitiz-dev/stickly-linux/releases) page.
2. Double-click the `.deb` file to install with **App Center / Software Install**, or install from a terminal:
   ```bash
   sudo apt update
   sudo apt install ./stickly_0.1.0_amd64.deb
   ```
3. Launch **Stickly** from the Ubuntu Application Menu (or run `stickly`).

The `.deb` package installs `/usr/bin/stickly`, the desktop entry (`/usr/share/applications/io.github.stickly.desktop`), and the application icon (`/usr/share/icons/hicolor/scalable/apps/io.github.stickly.svg`).

### Option 2: AppImage

1. Download `Stickly-<version>-x86_64.AppImage` from [**GitHub Releases**](https://github.com/chhitiz-dev/stickly-linux/releases).
2. Make it executable and run it:
   ```bash
   chmod +x Stickly-0.1.0-x86_64.AppImage
   ./Stickly-0.1.0-x86_64.AppImage
   ```
*(If Ubuntu 24.04 prompts for FUSE 2, see [Troubleshooting](#troubleshooting) below.)*

---

## System Requirements & Supported Ubuntu Versions

| Requirement | Details |
| :--- | :--- |
| **Operating System** | **Ubuntu 24.04 LTS** (primary target; requires GTK ≥ 4.10) and newer derivatives |
| **Ubuntu 22.04 LTS note** | Ubuntu 22.04 ships GTK 4.6 (`libgtk-4-1 4.6.x`), which is older than Stickly's GTK 4.10 baseline (`GtkAlertDialog` / `GtkFileDialog`) and is **not** targeted by the default `.deb` |
| **Architectures** | `x86_64` (`amd64`) prebuilt `.deb` and `.AppImage`; `arm64` supported when built from source via `build-deb.sh` |
| **Runtime Dependencies** | `libgtk-4-1 (>= 4.10)`, `libdbus-1-3`, `libc6` (resolved automatically by `apt` during `.deb` install) |
| **Recommended** | `gnome-shell-extension-appindicator` (enabled by default on Ubuntu Desktop for system tray support) |

---

## Build from Source

### Prerequisites (Ubuntu 24.04 LTS)

```bash
sudo apt update
sudo apt install -y build-essential pkg-config libgtk-4-dev libdbus-1-dev dpkg-dev desktop-file-utils
```

### Build, Test & Run

```bash
git clone https://github.com/chhitiz-dev/stickly-linux.git
cd stickly-linux
cargo test
cargo run
```

To include optional X11 window-position & Always-on-top support (`--features x11`):

```bash
cargo build --release --features x11
```

### Generate Packages Locally

```bash
# Build DEB package -> dist/stickly_<version>_<arch>.deb
./packaging/ubuntu/build-deb.sh

# Build AppImage (requires appimagetool in PATH) -> dist/Stickly-<version>-<arch>.AppImage
./packaging/ubuntu/build-appimage.sh
```

---

## Data Safety, Backups & Uninstallation

- **Database location**: `~/.local/share/stickly/stickly.db` (WAL-mode SQLite with automatic schema migrations).
- **Upgrades**: Upgrading the `.deb` package or replacing the `.AppImage` preserves all notes and automatically migrates the local SQLite schema.
- **Backups**: Open **Settings → Backup & Restore → Export Backup...** to save a portable JSON snapshot of all notes, checklists, and settings. You can also copy `~/.local/share/stickly/stickly.db` directly while Stickly is closed.
- **Uninstalling preserves your notes**:
  ```bash
  sudo apt remove stickly
  ```
  Removing `stickly` uninstalls the binary, desktop entry, and icon while keeping `~/.local/share/stickly/stickly.db` intact.
  To permanently delete local note data as well:
  ```bash
  rm -rf ~/.local/share/stickly ~/.config/autostart/io.github.stickly.desktop
  ```

---

## Troubleshooting

- **AppImage fails with `dlopen(): error loading libfuse.so.2` on Ubuntu 24.04**:
  ```bash
  sudo apt install libfuse2t64
  # Or run without FUSE:
  ./Stickly-0.1.0-x86_64.AppImage --appimage-extract-and-run
  ```
- **Remembering `(x, y)` positions & Always-on-top on Ubuntu GNOME Wayland**:
  - Wayland (`xdg-shell`) prevents desktop apps from reading/setting global screen coordinates or forcing always-on-top stacking.
  - Stickly restores window **dimensions** (`width × height`) natively on Wayland. On GNOME Wayland, press `Alt+Space → Always on Top` on any note.
  - If you run an **X11** session (`GDK_BACKEND=x11`) with a binary built using `--features x11`, global `(x, y)` restoration and in-app **Always on top** work automatically.
- **System tray icon not visible**:
  - Ensure **Ubuntu AppIndicators** (`gnome-shell-extension-appindicator`) is enabled. Even without a tray icon, launching **Stickly** from the Ubuntu Application Menu activates the running instance and reveals your notes.
- **Autostart diagnostics**:
  - Check `~/.local/share/stickly/startup.log` (also shown in **Settings**) and `~/.config/autostart/io.github.stickly.desktop` if login launch or note restoration behaves unexpectedly.

---

## Contributing

Contributions are welcome! Please read [`CONTRIBUTING.md`](CONTRIBUTING.md) before opening a Pull Request.

---

## License

Stickly is free, open-source software licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. See [`LICENSE`](LICENSE) and [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) for full details and dependency attributions.
