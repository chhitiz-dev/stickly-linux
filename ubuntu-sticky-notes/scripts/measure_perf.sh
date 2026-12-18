#!/usr/bin/env bash
set -euo pipefail

# Real performance measurement script for Stickly on Ubuntu desktop.
# Measures startup time, idle RSS RAM, idle CPU%, and SQLite save latency
# across 1, 5, 10, and 20 open sticky notes.

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$PROJECT_DIR"

echo "Building release binary..."
cargo build --release

BIN="$PROJECT_DIR/target/release/stickly"
if [[ ! -x "$BIN" ]]; then
  echo "Error: release binary not found at $BIN"
  exit 1
fi

echo ""
echo "=== SQLite Save Latency (release) ==="
cargo test --release measure_save_latency_1_and_20_notes -- --nocapture

seed_db() {
  local data_dir="$1"
  local count="$2"
  mkdir -p "$data_dir/stickly"
  python3 - "$data_dir/stickly/stickly.db" "$count" <<'PY'
import sqlite3, sys, time, uuid

db_path = sys.argv[1]
count = int(sys.argv[2])
now = int(time.time())

conn = sqlite3.connect(db_path)
conn.execute("PRAGMA user_version = 1;")
conn.executescript("""
CREATE TABLE IF NOT EXISTS notes (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL DEFAULT '',
    content TEXT NOT NULL DEFAULT '',
    formatting_json TEXT NOT NULL DEFAULT '[]',
    note_type TEXT NOT NULL,
    color TEXT NOT NULL,
    pos_x INTEGER,
    pos_y INTEGER,
    width INTEGER NOT NULL DEFAULT 260,
    height INTEGER NOT NULL DEFAULT 280,
    is_open INTEGER NOT NULL DEFAULT 1,
    is_minimized INTEGER NOT NULL DEFAULT 0,
    is_pinned INTEGER NOT NULL DEFAULT 0,
    always_on_top INTEGER NOT NULL DEFAULT 0,
    is_archived INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS checklist_items (
    id TEXT PRIMARY KEY,
    note_id TEXT NOT NULL,
    text TEXT NOT NULL,
    is_checked INTEGER NOT NULL DEFAULT 0,
    position INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS app_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    launch_on_startup INTEGER NOT NULL DEFAULT 0,
    restore_open_notes INTEGER NOT NULL DEFAULT 1,
    default_color TEXT NOT NULL DEFAULT 'yellow'
);
INSERT OR IGNORE INTO app_settings VALUES (1, 0, 1, 'yellow');
""")

colors = ["yellow", "blue", "green", "pink", "purple", "white"]
for i in range(count):
    nid = str(uuid.uuid4())
    conn.execute(
        "INSERT INTO notes VALUES (?, ?, ?, '[]', 'text', ?, NULL, NULL, 260, 280, 1, 0, 0, 0, 0, ?, ?)",
        (nid, f"Note {i+1}", f"Sample sticky note content #{i+1}", colors[i % len(colors)], now, now),
    )
conn.commit()
conn.close()
PY
}

echo ""
echo "=== GTK4 Runtime Measurements (requires active Wayland or X11 DISPLAY) ==="
printf "%-8s %-14s %-14s %-12s\n" "Notes" "Startup (ms)" "Idle VmRSS" "Idle CPU%"

for COUNT in 1 5 10 20; do
  TMP_XDG="$(mktemp -d)"
  LOG_FILE="$TMP_XDG/run.log"
  seed_db "$TMP_XDG" "$COUNT"

  STICKLY_MEASURE_STARTUP=1 XDG_DATA_HOME="$TMP_XDG" "$BIN" >"$LOG_FILE" 2>&1 &
  PID=$!

  # Allow GTK4 windows to map and settle, then measure idle CPU & RSS
  sleep 4.0
  STARTUP_MS="$(awk -F= '/^STICKLY_STARTUP_MS=/ {print $2}' "$LOG_FILE" | head -n1)"
  STARTUP_MS="${STARTUP_MS:-N/A}"

  RSS_KB="$(awk '/VmRSS:/ {print $2}' "/proc/$PID/status" 2>/dev/null || echo "0")"
  RSS_MB="$(awk "BEGIN {printf \"%.1f MB\", $RSS_KB / 1024}")"
  CPU_PCT="$(ps -p "$PID" -o %cpu= 2>/dev/null | xargs || echo "0.0")"

  kill -TERM "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true
  rm -rf "$TMP_XDG"

  printf "%-8s %-14s %-14s %-12s\n" "$COUNT" "${STARTUP_MS} ms" "$RSS_MB" "${CPU_PCT}%"
done
