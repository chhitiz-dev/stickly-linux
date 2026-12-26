# Third-Party Licenses and Attributions

Stickly (`stickly-linux`) is licensed under the **GNU General Public License v3.0 or later (GPL-3.0-or-later)**. See [`LICENSE`](LICENSE) for the full license text.

Stickly links against and bundles the following open-source libraries, all of which are compatible with GNU GPL v3.0:

## Direct Rust Dependencies (`Cargo.toml`)

| Crate | Version | License | Role |
| :--- | :--- | :--- | :--- |
| `gtk4` (plus `gdk4`, `gio`, `glib`, `pango`) | `0.9` | MIT | Safe Rust bindings for GTK4 desktop UI |
| `rusqlite` | `0.32` | MIT | Safe Rust wrapper for SQLite |
| `rusqlite` (`bundled` SQLite C library) | SQLite 3.x | Public Domain | Embedded local SQLite database engine |
| `serde` | `1.0` | MIT OR Apache-2.0 | Data serialization framework |
| `serde_json` | `1.0` | MIT OR Apache-2.0 | JSON serialization for formatting spans & backups |
| `uuid` | `1.11` | Apache-2.0 OR MIT | UUID v4 generation for notes & checklist items |
| `ksni` | `0.2` | LGPL-3.0 | StatusNotifierItem D-Bus system tray integration |
| `async-channel` | `2.3` | Apache-2.0 OR MIT | Channel bridging tray events to the GTK main loop |
| `gdk4-x11` *(optional `x11` feature)* | `0.9` | MIT | X11 surface bindings for window coordinates & stacking |
| `x11rb` *(optional `x11` feature)* | `0.13` | MIT OR Apache-2.0 | Pure-Rust X11 protocol client |

## System Runtime Libraries (Dynamically Linked on Ubuntu)

| Library | Ubuntu Package | License | Role |
| :--- | :--- | :--- | :--- |
| GTK 4 | `libgtk-4-1` (>= 4.10) | LGPL-2.1-or-later | Native Linux UI toolkit |
| GLib / GIO / Pango / GDK | `libglib2.0-0`, `libpango-1.0-0` | LGPL-2.1-or-later | Event loop, XDG dirs, text layout |
| D-Bus | `libdbus-1-3` | AFL-2.1 OR GPL-2.0-or-later | StatusNotifierItem tray IPC (`ksni`) |
| GNU C Library | `libc6` | LGPL-2.1-or-later | Standard C runtime |

## Attribution & Compliance Notes

- **GNU GPL v3.0**: When redistributing compiled binaries (`.deb` or `.AppImage`), source code or an offer for source code must be provided under GPL-3.0-or-later terms.
- **`ksni` (LGPL-3.0)**: Linked cleanly under GPL-3.0-compatible terms; unmodified crate source is available via `crates.io` and `Cargo.lock`.
- **MIT / Apache-2.0 crates**: Retain copyright and permission notices in distributed source repositories.
- **SQLite**: Placed in the public domain by its authors; bundled inside the release binary via `rusqlite` (`bundled` feature) to prevent cross-version system `libsqlite3` issues.
