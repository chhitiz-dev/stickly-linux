# Changelog

All notable changes to **Stickly** (`stickly-linux`) will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
