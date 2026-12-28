# Stickly (`stickly-linux`)

**Lightweight, open-source sticky notes and calendar workspace for Ubuntu Linux.**

Built natively with **Rust**, **GTK4**, and **SQLite**, Stickly combines fast floating desktop sticky notes with local calendar scheduling and optional Google Calendar sync—low memory usage, local-first privacy, and no mandatory cloud account.

Current version: **`0.7.0`**

---

## Screenshots

| Floating Sticky Notes | Notes Manager |
| :---: | :---: |
| ![Floating Sticky Notes](assets/screenshots/floating-notes.svg) | ![Notes Manager](assets/screenshots/notes-manager.svg) |

*(Vector UI previews matching Stickly's GTK4 stylesheet; live Ubuntu desktop screenshots can be dropped into `assets/screenshots/`.)*

---

## Features

### Sticky Note Windows
- **Physical Floating Windows**: Small, borderless, rounded, resizable windows draggable anywhere on the desktop (`GtkWindowHandle`).
- **Six Pastel Colours**: Yellow, Blue, Green, Pink, Purple, and White.
- **Four Note Types** (with in-place conversion between Text, List, and Checklist notes):
  - **Normal Text Notes**: Auto-revealing formatting toolbar (`H1`, `H2`, `B`, `I`, `U`, `Link`), formatting shortcuts (`Ctrl+Alt+1`/`2`, `Ctrl+B`, `Ctrl+I`, `Ctrl+U`, `Ctrl+K`), inline editing (`Ctrl+Z`, `Ctrl+Y`, `Ctrl+A`, `Ctrl+C`, `Ctrl+V`), safe hyperlink validation/auto-linking (`Ctrl+Click` to open), high-contrast cursor & selection across themes, and debounced auto-save.
  - **List Notes**: Bullet or numbered lists without checkboxes, keyboard navigation (`Up`/`Down`, `Enter`, `Backspace`/`Delete` on empty item), inline editing, and `Alt+Up`/`Alt+Down` reordering.
  - **Checklist Notes**: Line-by-line items with checkboxes, inline editing, item deletion, `Alt+Up`/`Alt+Down` reordering (preserving focus), automatic bottom grouping of completed items, and unticking back to original pending order (`original_position`).
  - **Calendar Notes**: Local schedules and meetings with start/end date & time, all-day events, recurrence rules, popup reminders, descriptions, and status badges (`Ongoing`, `Overdue`).

### Unified Workspace
- **Sidebar Navigation**: Switch between **Scheduled** (`All` / `Today` / `Upcoming` / `Past` with debounced search and **Sync** button), **Calendar / Day** (`Today` / `Upcoming` 30-day view with interactive month calendar), **Text Notes**, **List Notes**, **Checklist Notes**, **Calendar Notes**, and **Settings**.
- **Appearance & Date/Time Preferences**: Configurable **Theme Mode** (`System`, `Light`, `Dark`), **Date Format** (`Long`, `US`, `ISO`), **Time Format** (`12h`, `24h`), and week start day.
- **Window Management & Restoration**: Pin/unpin, minimize/restore, hide from desktop without deleting (stays active in the system tray), archive/restore, delete with confirmation, and automatic restoration of previously open notes on restart.

### Optional Calendar Integration (Google Calendar & Outlook)
- **Local-First**: All notes and schedules are stored in local SQLite first; calendar sync is completely optional.
- **Real OAuth 2.0 + PKCE**: Clicking **Connect Google** or **Connect Outlook** in **Settings** opens your system default browser using a loopback callback (`http://127.0.0.1`). If OAuth credentials are not configured yet, the buttons remain clickable and display step-by-step setup instructions.
- **Secure Token Storage (Linux Secret Service)**: OAuth tokens are stored exclusively via the native **`org.freedesktop.secrets` D-Bus API** (GNOME Keyring) with an optional `secret-tool` CLI fallback—**never** as plain-text SQLite values, logs, or process arguments. Settings checks Secret Service availability ahead of time and shows a warning banner with install instructions and a **Retry** button if unavailable.
- **Google Calendar Event Sync** *(implemented)*:
  - Pulls events and meetings from your **primary** Google Calendar (`-30` to `+180` days) with automatic access-token refresh and pagination.
  - Handles timed events (converted to local time via RFC 3339), all-day events (exclusive end date conversion), descriptions, locations, HTTPS-only meeting links (`hangoutLink`), popup reminder offsets, and cancellations.
  - Upserts safely via the `calendar_sync` table without duplicating events or touching local-only schedules.
  - Displays a **Google** badge on synced rows, auto-syncs after connecting and on startup, and provides **Sync** (Scheduled page) and **Sync Now** (Settings card) controls.
- **Outlook Calendar**: OAuth 2.0 connection/disconnection via Microsoft Entra is implemented; external event syncing for Outlook is **not yet implemented**.

### Desktop Integration & Backups
- Ubuntu Application Menu launcher and `StatusNotifierItem` (`ksni`) system tray menu with fallback pixmap icon.
- Hardened launch at Ubuntu login (`~/.config/autostart/io.github.stickly.desktop`) with self-repair and bounded startup diagnostic log (`~/.local/share/stickly/startup.log`).
- Local JSON backup export/restore (**schema v3**, backward-compatible with v1 & v2 backups) alongside WAL-mode SQLite (**schema v5**).

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+N` | New Text Note |
| `Ctrl+Shift+L` | New List Note |
| `Ctrl+Shift+N` | New Checklist Note |
| `Ctrl+Shift+C` | New Calendar Note |
| `Ctrl+M` | Open Workspace / Notes Manager |
| `Ctrl+,` | Open Settings |
| `Ctrl+Q` | Quit Stickly |

---

## Installation

### Option 1: Ubuntu DEB Package (Recommended)

Normal Ubuntu users do **not** need Rust, Cargo, or developer tools:

1. Download `stickly_<version>_amd64.deb` from the [**GitHub Releases**](https://github.com/chhitiz-dev/stickly-linux/releases) page.
2. Double-click the `.deb` file to install with **App Center / Software Install**, or install from a terminal:
   ```bash
   sudo apt update
   sudo apt install ./stickly_0.7.0_amd64.deb
   ```
3. Launch **Stickly** from the Ubuntu Application Menu (or run `stickly`).

The `.deb` package installs `/usr/bin/stickly`, the desktop entry (`/usr/share/applications/io.github.stickly.desktop`), and the application icon (`/usr/share/icons/hicolor/scalable/apps/io.github.stickly.svg`).

### Option 2: AppImage

1. Download `Stickly-<version>-x86_64.AppImage` from [**GitHub Releases**](https://github.com/chhitiz-dev/stickly-linux/releases).
2. Make it executable and run it:
   ```bash
   chmod +x Stickly-0.7.0-x86_64.AppImage
   ./Stickly-0.7.0-x86_64.AppImage
   ```

*(If Ubuntu 24.04 prompts for FUSE 2, see [Troubleshooting](#troubleshooting) below.)*

---

## Optional: Calendar OAuth Configuration

Stickly never hardcodes OAuth credentials. To enable **Connect Google** or **Connect Outlook**, supply your own OAuth client configuration via **environment variables** (highest priority) or `$XDG_CONFIG_HOME/stickly/oauth.json` (typically `~/.config/stickly/oauth.json`). See [`.env.example`](.env.example).

### Google Calendar
1. In **Google Cloud Console**, enable the **Google Calendar API**.
2. Under **APIs & Services → Credentials**, create an **OAuth 2.0 Client ID** of type **Desktop app**.
3. Configure scope: `openid email https://www.googleapis.com/auth/calendar.events`.
4. Provide credentials via environment variables:
   ```bash
   export STICKLY_GOOGLE_CLIENT_ID="<your-client-id>"
   export STICKLY_GOOGLE_CLIENT_SECRET="<optional-client-secret>"
   ```
   Or create `~/.config/stickly/oauth.json`:
   ```json
   {
     "google_client_id": "<your-client-id>"
   }
   ```

### Microsoft Outlook (OAuth Sign-In)
1. In **Microsoft Entra admin center → App registrations → New registration**, add platform **Mobile and desktop applications** with loopback redirect URI `http://127.0.0.1`.
2. Add delegated Microsoft Graph permissions: `openid email offline_access User.Read Calendars.ReadWrite`.
3. Provide credentials via environment variables:
   ```bash
   export STICKLY_MICROSOFT_CLIENT_ID="<your-client-id>"
   export STICKLY_MICROSOFT_TENANT_ID="common"
   ```
   Or include `"microsoft_client_id"` and `"microsoft_tenant_id"` in `~/.config/stickly/oauth.json`.

*(Note: OAuth client config files never store access/refresh tokens. Tokens live strictly in Linux Secret Service. For Google/Outlook requests, `curl` is required.)*

---

## System Requirements & Supported Ubuntu Versions

| Requirement | Details |
| :--- | :--- |
| **Operating System** | **Ubuntu 24.04 LTS** (primary target; requires GTK ≥ 4.10) and newer derivatives |
| **Ubuntu 22.04 LTS note** | Ubuntu 22.04 ships GTK 4.6 (`libgtk-4-1 4.6.x`), which is older than Stickly's GTK 4.10 baseline (`GtkAlertDialog` / `GtkFileDialog`) and is **not** targeted by the default `.deb` |
| **Architectures** | `x86_64` (`amd64`) prebuilt `.deb` and `.AppImage`; `arm64` supported when built from source via `build-deb.sh` |
| **Runtime Dependencies** | `libgtk-4-1 (>= 4.10)`, `libdbus-1-3`, `libc6` (resolved automatically by `apt` during `.deb` install) |
| **Recommended** | `gnome-shell-extension-appindicator` (system tray), `gnome-keyring`, `libsecret-tools` (fallback Secret Service CLI), `curl` (HTTPS OAuth & Google Calendar sync) |

---

## Build from Source

### Prerequisites (Ubuntu 24.04 LTS)

```bash
sudo apt update
sudo apt install -y build-essential pkg-config libgtk-4-dev libdbus-1-dev dpkg-dev desktop-file-utils
```

### Build, Check, Test & Run

```bash
git clone https://github.com/chhitiz-dev/stickly-linux.git
cd stickly-linux/ubuntu-sticky-notes
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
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

- **Database location**: `~/.local/share/stickly/stickly.db` (WAL-mode SQLite schema v5 with automatic migrations).
- **OAuth tokens**: Stored in Linux Secret Service (GNOME Keyring / `org.freedesktop.secrets`), **never** in SQLite or JSON backups.
- **Upgrades**: Upgrading the `.deb` package or replacing the `.AppImage` preserves all notes and schedules and automatically migrates the local SQLite schema.
- **Backups**: Open **Settings → Backup & Restore → Export Backup...** to save a portable JSON snapshot (schema v3; compatible with v1/v2 imports). You can also copy `~/.local/share/stickly/stickly.db` directly while Stickly is closed.
- **Uninstalling preserves your notes**:
  ```bash
  sudo apt remove stickly
  ```
  Removing `stickly` uninstalls the binary, desktop entry, and icon while keeping `~/.local/share/stickly/stickly.db` intact.
  To permanently delete local note data as well:
  ```bash
  rm -rf ~/.local/share/stickly ~/.config/stickly/oauth.json ~/.config/autostart/io.github.stickly.desktop
  ```

---

## Troubleshooting

- **Google Calendar connected, but no meetings appear**:
  - Click **Sync** on the **Scheduled** page or **Sync Now** in **Settings → Google Calendar**.
  - Only the **primary** Google Calendar within `-30` to `+180` days is currently synced.
  - Ensure the **Google Calendar API** is enabled in Google Cloud Console and `curl` is installed (`sudo apt install curl`). If your session expired or returned HTTP 401/403, click **Reconnect**.
- **Linux Secret Service / GNOME Keyring unavailable**:
  - Install the keyring and optional CLI fallback:
    ```bash
    sudo apt install libsecret-tools gnome-keyring
    ```
  - Make sure a Secret Service daemon is running in your desktop session, then click **Retry** in Settings.
- **AppImage fails with `dlopen(): error loading libfuse.so.2` on Ubuntu 24.04**:
  ```bash
  sudo apt install libfuse2t64
  # Or run without FUSE:
  ./Stickly-0.7.0-x86_64.AppImage --appimage-extract-and-run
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
