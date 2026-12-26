# Changelog

All notable changes to **Stickly** (`stickly-linux`) will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **List Notes** (`NoteType::List`) with bullet/numbered style toggle, keyboard navigation (`Up`/`Down`, `Enter`, `Backspace`/`Delete` on empty item), and reordering (`Alt+Up`/`Alt+Down`).
- Compact auto-revealing formatting toolbar in Normal Text Notes (`H1`, `H2`, `B`, `I`, `U`, `Link`) with shortcuts (`Ctrl+Alt+1`, `Ctrl+Alt+2`, `Ctrl+B`, `Ctrl+I`, `Ctrl+U`, `Ctrl+K`), inline typing format persistence, URL validation, auto-detected hyperlinks, click-to-open/edit/remove popover, and `Ctrl+Click` direct open.
- Three-type creation bar in Notes Manager (`Text Note`, `List Note`, `Checklist`), `New List Note` tray entry (`Ctrl+Shift+L`), and lossless in-place note-type conversion with confirmation dialogs when formatting or checked states change.
- Startup diagnostic log at `$XDG_DATA_HOME/stickly/startup.log` (bounded to 128 KB) and automatic repair of stale/missing XDG autostart entries.
- Backward-compatible SQLite schema **v3** migration (`note_type` widened to `text`/`list`/`checklist`, `notes.list_style`, `checklist_items.original_position`) and JSON backup schema **v2** (preserving v1 import compatibility).

### Fixed
- Dark-theme cursor and text selection visibility across all 6 pastel note colours using explicit `caret-color`, `-gtk-secondary-caret-color`, and high-contrast `selection` rules.
- Checklist unchecking now restores items to their original pending order via persisted `original_position` and preserves focus when reordering with `Alt+Up`/`Alt+Down`.
- Hardened Ubuntu XDG autostart `.desktop` generation (`TryExec`, `Hidden=false`, `StartupWMClass`, executable check, conditional quoting), kept tray hold alive when closing/hiding all windows, and guarded the autostart settings switch against recursive re-entry on write failure.
- Removed unused `Database::open_default`, eliminated a Clippy redundant closure, and wrapped long lines in `note_window.rs`, `note_manager.rs`, and `app.rs`.

## [0.1.0] - 2026-12-17

### Added
- Native GTK4 floating sticky notes with minimal header dragging (`WindowHandle`) and resizing.
- Six pastel note themes: Yellow, Blue, Green, Pink, Purple, and White.
- Normal Text Notes with `Ctrl+B`, `Ctrl+I`, `Ctrl+U`, `Ctrl+Z`, `Ctrl+Y`, `Ctrl+A`, `Ctrl+C`, `Ctrl+V` and debounced auto-save.
- Checklist Notes with line-by-line items, preserved pending order, automatic bottom grouping of completed items, unticking back to original order, and item reordering.
- Local SQLite persistence (`$XDG_DATA_HOME/stickly/stickly.db`) with WAL mode, automatic migrations, search, archive/restore, and JSON backup export/restore.
- Notes Manager window for browsing, searching, archiving, and restoring notes.
- System tray integration (`StatusNotifierItem` via `ksni`) with fallback pixmap icon.
- XDG Autostart settings (`Launch automatically at login`, `Start minimized`, `Restore previously open notes`, `Show notes automatically`).
- Ubuntu `.deb` and `.AppImage` packaging scripts and GitHub Actions CI/Release workflows.
