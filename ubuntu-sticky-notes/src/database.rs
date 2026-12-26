use crate::models::{
    now_unix_secs, AppSettings, BackupBundle, CalendarReminder, CalendarSchedule,
    CalendarScheduleWithReminders, ChecklistItem, DateFormat, ListStyle, Note, NoteColor, NoteType,
    NoteWithItems, TextSpan, ThemeMode, TimeFormat, CURRENT_BACKUP_SCHEMA_VERSION,
};
use crate::oauth::SyncedExternalEvent;
use gtk4::glib;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const LATEST_SCHEMA_VERSION: i32 = 5;

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    InvalidBackup(String),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(err) => write!(f, "SQLite error: {err}"),
            Self::Json(err) => write!(f, "JSON serialization error: {err}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::InvalidBackup(msg) => write!(f, "Invalid backup file: {msg}"),
        }
    }
}

impl Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<serde_json::Error> for DbError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<std::io::Error> for DbError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SyncApplyStats {
    pub added: usize,
    pub updated: usize,
    pub cancelled: usize,
}

pub struct Database {
    conn: Connection,
}

impl Database {
    /// Resolves `$XDG_DATA_HOME/stickly/stickly.db` using GLib's XDG data dir.
    pub fn default_db_path() -> PathBuf {
        glib::user_data_dir().join("stickly").join("stickly.db")
    }

    pub fn open_at(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::initialize(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::initialize(conn)
    }

    fn initialize(mut conn: Connection) -> Result<Self, DbError> {
        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;
            ",
        )?;

        Self::migrate(&mut conn)?;
        Ok(Self { conn })
    }

    fn has_column(tx: &Transaction<'_>, table: &str, column: &str) -> Result<bool, DbError> {
        let sql = format!("PRAGMA table_info({table});");
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for row in rows {
            if row? == column {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn migrate(conn: &mut Connection) -> Result<(), DbError> {
        let current_version: i32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;

        if current_version >= LATEST_SCHEMA_VERSION {
            return Ok(());
        }

        // Disable foreign keys only when rebuilding `notes` (v2 -> v3 or v3 -> v4) so
        // ON DELETE CASCADE does not drop existing checklist/calendar rows during table swap.
        if current_version < 4 {
            conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
        }

        let res = (|| -> Result<(), DbError> {
            let tx = conn.transaction()?;

            if current_version < 1 {
                tx.execute_batch(
                    "
                    CREATE TABLE IF NOT EXISTS notes (
                        id              TEXT PRIMARY KEY,
                        title           TEXT NOT NULL DEFAULT '',
                        content         TEXT NOT NULL DEFAULT '',
                        formatting_json TEXT NOT NULL DEFAULT '[]',
                        note_type       TEXT NOT NULL CHECK (note_type IN ('text', 'list', 'checklist', 'calendar')),
                        list_style      TEXT NOT NULL DEFAULT 'bullet' CHECK (list_style IN ('bullet', 'numbered')),
                        color           TEXT NOT NULL CHECK (color IN ('yellow', 'blue', 'green', 'pink', 'purple', 'white')),
                        pos_x           INTEGER,
                        pos_y           INTEGER,
                        width           INTEGER NOT NULL DEFAULT 280,
                        height          INTEGER NOT NULL DEFAULT 290,
                        is_open         INTEGER NOT NULL DEFAULT 1,
                        is_minimized    INTEGER NOT NULL DEFAULT 0,
                        is_pinned       INTEGER NOT NULL DEFAULT 0,
                        always_on_top   INTEGER NOT NULL DEFAULT 0,
                        is_archived     INTEGER NOT NULL DEFAULT 0,
                        created_at      INTEGER NOT NULL,
                        updated_at      INTEGER NOT NULL
                    );

                    CREATE TABLE IF NOT EXISTS checklist_items (
                        id                TEXT PRIMARY KEY,
                        note_id           TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
                        text              TEXT NOT NULL,
                        is_checked        INTEGER NOT NULL DEFAULT 0,
                        position          INTEGER NOT NULL DEFAULT 0,
                        original_position INTEGER NOT NULL DEFAULT 0,
                        created_at        INTEGER NOT NULL,
                        updated_at        INTEGER NOT NULL
                    );

                    CREATE TABLE IF NOT EXISTS app_settings (
                        id                       INTEGER PRIMARY KEY CHECK (id = 1),
                        launch_on_startup        INTEGER NOT NULL DEFAULT 0,
                        start_minimized          INTEGER NOT NULL DEFAULT 0,
                        restore_open_notes       INTEGER NOT NULL DEFAULT 1,
                        show_notes_automatically INTEGER NOT NULL DEFAULT 1,
                        default_color            TEXT NOT NULL DEFAULT 'yellow',
                        default_reminder_min     INTEGER DEFAULT 15,
                        theme_mode               TEXT NOT NULL DEFAULT 'system',
                        time_format              TEXT NOT NULL DEFAULT '12h',
                        date_format              TEXT NOT NULL DEFAULT 'long',
                        week_start_sunday        INTEGER NOT NULL DEFAULT 0
                    );

                    INSERT OR IGNORE INTO app_settings (
                        id, launch_on_startup, start_minimized, restore_open_notes,
                        show_notes_automatically, default_color, default_reminder_min,
                        theme_mode, time_format, date_format, week_start_sunday
                    )
                    VALUES (1, 0, 0, 1, 1, 'yellow', 15, 'system', '12h', 'long', 0);

                    CREATE INDEX IF NOT EXISTS idx_notes_open_archived
                        ON notes (is_archived, is_open, is_pinned);
                    CREATE INDEX IF NOT EXISTS idx_notes_updated
                        ON notes (updated_at DESC);
                    CREATE INDEX IF NOT EXISTS idx_checklist_note_order
                        ON checklist_items (note_id, is_checked, position ASC);
                    ",
                )?;
                Self::create_calendar_tables_tx(&tx)?;
            } else {
                if current_version < 2 {
                    if !Self::has_column(&tx, "app_settings", "start_minimized")? {
                        tx.execute_batch(
                            "ALTER TABLE app_settings ADD COLUMN start_minimized INTEGER NOT NULL DEFAULT 0;",
                        )?;
                    }
                    if !Self::has_column(&tx, "app_settings", "show_notes_automatically")? {
                        tx.execute_batch(
                            "ALTER TABLE app_settings ADD COLUMN show_notes_automatically INTEGER NOT NULL DEFAULT 1;",
                        )?;
                    }
                }

                if current_version < 3 {
                    // Rebuild `notes` to widen note_type CHECK to include 'list' and add `list_style`.
                    let has_list_style = Self::has_column(&tx, "notes", "list_style")?;
                    let select_list_style = if has_list_style {
                        "list_style"
                    } else {
                        "'bullet'"
                    };
                    let copy_sql = format!(
                        "
                        CREATE TABLE notes_v3 (
                            id              TEXT PRIMARY KEY,
                            title           TEXT NOT NULL DEFAULT '',
                            content         TEXT NOT NULL DEFAULT '',
                            formatting_json TEXT NOT NULL DEFAULT '[]',
                            note_type       TEXT NOT NULL CHECK (note_type IN ('text', 'list', 'checklist')),
                            list_style      TEXT NOT NULL DEFAULT 'bullet' CHECK (list_style IN ('bullet', 'numbered')),
                            color           TEXT NOT NULL CHECK (color IN ('yellow', 'blue', 'green', 'pink', 'purple', 'white')),
                            pos_x           INTEGER,
                            pos_y           INTEGER,
                            width           INTEGER NOT NULL DEFAULT 280,
                            height          INTEGER NOT NULL DEFAULT 290,
                            is_open         INTEGER NOT NULL DEFAULT 1,
                            is_minimized    INTEGER NOT NULL DEFAULT 0,
                            is_pinned       INTEGER NOT NULL DEFAULT 0,
                            always_on_top   INTEGER NOT NULL DEFAULT 0,
                            is_archived     INTEGER NOT NULL DEFAULT 0,
                            created_at      INTEGER NOT NULL,
                            updated_at      INTEGER NOT NULL
                        );

                        INSERT INTO notes_v3 (
                            id, title, content, formatting_json, note_type, list_style, color,
                            pos_x, pos_y, width, height,
                            is_open, is_minimized, is_pinned, always_on_top, is_archived,
                            created_at, updated_at
                        )
                        SELECT
                            id, title, content, formatting_json, note_type, {select_list_style}, color,
                            pos_x, pos_y, width, height,
                            is_open, is_minimized, is_pinned, always_on_top, is_archived,
                            created_at, updated_at
                        FROM notes;

                        DROP TABLE notes;
                        ALTER TABLE notes_v3 RENAME TO notes;

                        CREATE INDEX IF NOT EXISTS idx_notes_open_archived
                            ON notes (is_archived, is_open, is_pinned);
                        CREATE INDEX IF NOT EXISTS idx_notes_updated
                            ON notes (updated_at DESC);
                        "
                    );
                    tx.execute_batch(&copy_sql)?;

                    if !Self::has_column(&tx, "checklist_items", "original_position")? {
                        tx.execute_batch(
                            "
                            ALTER TABLE checklist_items ADD COLUMN original_position INTEGER NOT NULL DEFAULT 0;
                            UPDATE checklist_items SET original_position = position;
                            ",
                        )?;
                    }
                }

                if current_version < 4 {
                    // Rebuild `notes` to widen note_type CHECK to include 'calendar'.
                    tx.execute_batch(
                        "
                        CREATE TABLE notes_v4 (
                            id              TEXT PRIMARY KEY,
                            title           TEXT NOT NULL DEFAULT '',
                            content         TEXT NOT NULL DEFAULT '',
                            formatting_json TEXT NOT NULL DEFAULT '[]',
                            note_type       TEXT NOT NULL CHECK (note_type IN ('text', 'list', 'checklist', 'calendar')),
                            list_style      TEXT NOT NULL DEFAULT 'bullet' CHECK (list_style IN ('bullet', 'numbered')),
                            color           TEXT NOT NULL CHECK (color IN ('yellow', 'blue', 'green', 'pink', 'purple', 'white')),
                            pos_x           INTEGER,
                            pos_y           INTEGER,
                            width           INTEGER NOT NULL DEFAULT 280,
                            height          INTEGER NOT NULL DEFAULT 290,
                            is_open         INTEGER NOT NULL DEFAULT 1,
                            is_minimized    INTEGER NOT NULL DEFAULT 0,
                            is_pinned       INTEGER NOT NULL DEFAULT 0,
                            always_on_top   INTEGER NOT NULL DEFAULT 0,
                            is_archived     INTEGER NOT NULL DEFAULT 0,
                            created_at      INTEGER NOT NULL,
                            updated_at      INTEGER NOT NULL
                        );

                        INSERT INTO notes_v4 (
                            id, title, content, formatting_json, note_type, list_style, color,
                            pos_x, pos_y, width, height,
                            is_open, is_minimized, is_pinned, always_on_top, is_archived,
                            created_at, updated_at
                        )
                        SELECT
                            id, title, content, formatting_json, note_type, list_style, color,
                            pos_x, pos_y, width, height,
                            is_open, is_minimized, is_pinned, always_on_top, is_archived,
                            created_at, updated_at
                        FROM notes;

                        DROP TABLE notes;
                        ALTER TABLE notes_v4 RENAME TO notes;

                        CREATE INDEX IF NOT EXISTS idx_notes_open_archived
                            ON notes (is_archived, is_open, is_pinned);
                        CREATE INDEX IF NOT EXISTS idx_notes_updated
                            ON notes (updated_at DESC);
                        ",
                    )?;
                    Self::create_calendar_tables_tx(&tx)?;
                }

                if current_version < 5 {
                    if !Self::has_column(&tx, "app_settings", "default_reminder_min")? {
                        tx.execute_batch(
                            "ALTER TABLE app_settings ADD COLUMN default_reminder_min INTEGER DEFAULT 15;",
                        )?;
                    }
                    if !Self::has_column(&tx, "app_settings", "theme_mode")? {
                        tx.execute_batch(
                            "ALTER TABLE app_settings ADD COLUMN theme_mode TEXT NOT NULL DEFAULT 'system';",
                        )?;
                    }
                    if !Self::has_column(&tx, "app_settings", "time_format")? {
                        tx.execute_batch(
                            "ALTER TABLE app_settings ADD COLUMN time_format TEXT NOT NULL DEFAULT '12h';",
                        )?;
                    }
                    if !Self::has_column(&tx, "app_settings", "date_format")? {
                        tx.execute_batch(
                            "ALTER TABLE app_settings ADD COLUMN date_format TEXT NOT NULL DEFAULT 'long';",
                        )?;
                    }
                    if !Self::has_column(&tx, "app_settings", "week_start_sunday")? {
                        tx.execute_batch(
                            "ALTER TABLE app_settings ADD COLUMN week_start_sunday INTEGER NOT NULL DEFAULT 0;",
                        )?;
                    }
                }
            }

            tx.pragma_update(None, "user_version", LATEST_SCHEMA_VERSION)?;
            tx.commit()?;
            Ok(())
        })();

        let fk_res = conn.execute_batch("PRAGMA foreign_keys = ON;");
        res?;
        fk_res?;
        Ok(())
    }

    fn create_calendar_tables_tx(tx: &Transaction<'_>) -> Result<(), DbError> {
        tx.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS calendar_schedules (
                id                  TEXT PRIMARY KEY,
                note_id             TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
                title               TEXT NOT NULL,
                description         TEXT NOT NULL DEFAULT '',
                start_datetime      TEXT NOT NULL,
                end_datetime        TEXT NOT NULL,
                is_all_day          INTEGER NOT NULL DEFAULT 0,
                timezone            TEXT NOT NULL DEFAULT 'UTC',
                recurrence_rule     TEXT,
                recurrence_end_date TEXT,
                recurrence_count    INTEGER,
                parent_schedule_id  TEXT REFERENCES calendar_schedules(id) ON DELETE CASCADE,
                exception_date      TEXT,
                is_cancelled        INTEGER NOT NULL DEFAULT 0,
                created_at          INTEGER NOT NULL,
                updated_at          INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS calendar_reminders (
                id                  TEXT PRIMARY KEY,
                schedule_id         TEXT NOT NULL REFERENCES calendar_schedules(id) ON DELETE CASCADE,
                reminder_offset_min INTEGER NOT NULL,
                notification_status TEXT NOT NULL DEFAULT 'pending',
                notified_at         INTEGER
            );

            -- Sync metadata only (OAuth tokens & secrets are never stored in SQLite).
            CREATE TABLE IF NOT EXISTS calendar_sync (
                id                   TEXT PRIMARY KEY,
                schedule_id          TEXT NOT NULL REFERENCES calendar_schedules(id) ON DELETE CASCADE,
                provider             TEXT NOT NULL,
                external_calendar_id TEXT NOT NULL,
                external_event_id    TEXT NOT NULL,
                external_updated_at  TEXT,
                last_synced_at       INTEGER,
                sync_status          TEXT NOT NULL DEFAULT 'local_only',
                sync_error           TEXT,
                UNIQUE (provider, external_calendar_id, external_event_id)
            );

            CREATE INDEX IF NOT EXISTS idx_calendar_schedules_note_start
                ON calendar_schedules (note_id, is_cancelled, start_datetime);
            CREATE INDEX IF NOT EXISTS idx_calendar_schedules_range
                ON calendar_schedules (start_datetime, end_datetime);
            CREATE INDEX IF NOT EXISTS idx_calendar_schedules_parent
                ON calendar_schedules (parent_schedule_id, exception_date);
            CREATE INDEX IF NOT EXISTS idx_calendar_reminders_schedule
                ON calendar_reminders (schedule_id, notification_status);
            CREATE INDEX IF NOT EXISTS idx_calendar_sync_schedule
                ON calendar_sync (schedule_id, provider);
            ",
        )?;
        Ok(())
    }

    pub fn create_note(&mut self, note: &Note) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        Self::upsert_note_tx(&tx, note)?;
        tx.commit()?;
        Ok(())
    }

    pub fn save_note(&mut self, note: &Note) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        Self::upsert_note_tx(&tx, note)?;
        tx.commit()?;
        Ok(())
    }

    /// Saves note metadata and optional list/checklist items inside one atomic SQLite transaction.
    pub fn save_note_with_items(
        &mut self,
        note: &Note,
        items: Option<&[ChecklistItem]>,
    ) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        Self::upsert_note_tx(&tx, note)?;
        if let Some(note_items) = items {
            Self::replace_checklist_items_tx(&tx, &note.id, note_items)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Flushes multiple notes and optional items inside one SQLite transaction.
    pub fn save_notes_batch(
        &mut self,
        entries: &[(Note, Option<Vec<ChecklistItem>>)],
    ) -> Result<(), DbError> {
        if entries.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        for (note, items) in entries {
            Self::upsert_note_tx(&tx, note)?;
            if let Some(note_items) = items {
                Self::replace_checklist_items_tx(&tx, &note.id, note_items)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn has_any_notes(&self) -> Result<bool, DbError> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM notes LIMIT 1)")?;
        let exists: i32 = stmt.query_row([], |row| row.get(0))?;
        Ok(exists != 0)
    }

    fn upsert_note_tx(tx: &Transaction<'_>, note: &Note) -> Result<(), DbError> {
        let formatting_json = if note.formatting.is_empty() {
            "[]".to_string()
        } else {
            serde_json::to_string(&note.formatting)?
        };
        let mut stmt = tx.prepare_cached(
            "
            INSERT INTO notes (
                id, title, content, formatting_json, note_type, list_style, color,
                pos_x, pos_y, width, height,
                is_open, is_minimized, is_pinned, always_on_top, is_archived,
                created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15, ?16,
                ?17, ?18
            )
            ON CONFLICT(id) DO UPDATE SET
                title           = excluded.title,
                content         = excluded.content,
                formatting_json = excluded.formatting_json,
                note_type       = excluded.note_type,
                list_style      = excluded.list_style,
                color           = excluded.color,
                pos_x           = excluded.pos_x,
                pos_y           = excluded.pos_y,
                width           = excluded.width,
                height          = excluded.height,
                is_open         = excluded.is_open,
                is_minimized    = excluded.is_minimized,
                is_pinned       = excluded.is_pinned,
                always_on_top   = excluded.always_on_top,
                is_archived     = excluded.is_archived,
                updated_at      = excluded.updated_at
            ",
        )?;
        stmt.execute(params![
            note.id,
            note.title,
            note.content,
            formatting_json,
            note.note_type.as_str(),
            note.list_style.as_str(),
            note.color.as_str(),
            note.pos_x,
            note.pos_y,
            note.width,
            note.height,
            i32::from(note.is_open),
            i32::from(note.is_minimized),
            i32::from(note.is_pinned),
            i32::from(note.always_on_top),
            i32::from(note.is_archived),
            note.created_at,
            note.updated_at,
        ])?;
        Ok(())
    }

    pub fn get_note_with_items(&self, note_id: &str) -> Result<Option<NoteWithItems>, DbError> {
        let note = self
            .conn
            .query_row(
                "
                SELECT id, title, content, formatting_json, note_type, list_style, color,
                       pos_x, pos_y, width, height,
                       is_open, is_minimized, is_pinned, always_on_top, is_archived,
                       created_at, updated_at
                FROM notes
                WHERE id = ?1
                ",
                params![note_id],
                Self::row_to_note,
            )
            .optional()?;

        match note {
            Some(n) => {
                let items = self.get_checklist_items(&n.id)?;
                Ok(Some(NoteWithItems { note: n, items }))
            }
            None => Ok(None),
        }
    }

    pub fn list_notes(
        &self,
        archived: bool,
        search_query: Option<&str>,
    ) -> Result<Vec<NoteWithItems>, DbError> {
        let normalized_query = search_query
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(|q| format!("%{}%", q.to_lowercase()));

        let mut notes = Vec::new();
        if let Some(pattern) = normalized_query {
            let mut stmt = self.conn.prepare_cached(
                "
                SELECT DISTINCT n.id, n.title, n.content, n.formatting_json, n.note_type,
                       n.list_style, n.color,
                       n.pos_x, n.pos_y, n.width, n.height,
                       n.is_open, n.is_minimized, n.is_pinned, n.always_on_top, n.is_archived,
                       n.created_at, n.updated_at
                FROM notes n
                LEFT JOIN checklist_items ci ON ci.note_id = n.id
                WHERE n.is_archived = ?1
                  AND (
                      LOWER(n.title) LIKE ?2
                      OR LOWER(n.content) LIKE ?2
                      OR LOWER(COALESCE(ci.text, '')) LIKE ?2
                  )
                ORDER BY n.is_pinned DESC, n.updated_at DESC
                ",
            )?;
            let rows = stmt.query_map(params![i32::from(archived), pattern], Self::row_to_note)?;
            for row in rows {
                notes.push(row?);
            }
        } else {
            let mut stmt = self.conn.prepare_cached(
                "
                SELECT id, title, content, formatting_json, note_type, list_style, color,
                       pos_x, pos_y, width, height,
                       is_open, is_minimized, is_pinned, always_on_top, is_archived,
                       created_at, updated_at
                FROM notes
                WHERE is_archived = ?1
                ORDER BY is_pinned DESC, updated_at DESC
                ",
            )?;
            let rows = stmt.query_map(params![i32::from(archived)], Self::row_to_note)?;
            for row in rows {
                notes.push(row?);
            }
        }

        self.attach_items_batch(notes)
    }

    pub fn list_open_notes(&self) -> Result<Vec<NoteWithItems>, DbError> {
        let mut stmt = self.conn.prepare_cached(
            "
            SELECT id, title, content, formatting_json, note_type, list_style, color,
                   pos_x, pos_y, width, height,
                   is_open, is_minimized, is_pinned, always_on_top, is_archived,
                   created_at, updated_at
            FROM notes
            WHERE is_archived = 0 AND (is_open = 1 OR is_pinned = 1)
            ORDER BY updated_at ASC
            ",
        )?;
        let rows = stmt.query_map([], Self::row_to_note)?;
        let mut notes = Vec::new();
        for row in rows {
            notes.push(row?);
        }
        self.attach_items_batch(notes)
    }

    pub fn delete_note(&mut self, note_id: &str) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM notes WHERE id = ?1", params![note_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_checklist_items(&self, note_id: &str) -> Result<Vec<ChecklistItem>, DbError> {
        let mut stmt = self.conn.prepare_cached(
            "
            SELECT id, note_id, text, is_checked, position, original_position, created_at, updated_at
            FROM checklist_items
            WHERE note_id = ?1
            ORDER BY is_checked ASC, position ASC, original_position ASC, created_at ASC
            ",
        )?;
        let rows = stmt.query_map(params![note_id], Self::row_to_checklist_item)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    /// Atomically replaces all list/checklist items for a note and updates its timestamp.
    #[cfg(test)]
    pub fn save_checklist_items(
        &mut self,
        note_id: &str,
        items: &[ChecklistItem],
    ) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        Self::replace_checklist_items_tx(&tx, note_id, items)?;
        {
            let mut stmt = tx.prepare_cached("UPDATE notes SET updated_at = ?1 WHERE id = ?2")?;
            stmt.execute(params![now_unix_secs(), note_id])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn replace_checklist_items_tx(
        tx: &Transaction<'_>,
        note_id: &str,
        items: &[ChecklistItem],
    ) -> Result<(), DbError> {
        {
            let mut del_stmt =
                tx.prepare_cached("DELETE FROM checklist_items WHERE note_id = ?1")?;
            del_stmt.execute(params![note_id])?;
        }
        if items.is_empty() {
            return Ok(());
        }
        let mut stmt = tx.prepare_cached(
            "
            INSERT INTO checklist_items (
                id, note_id, text, is_checked, position, original_position, created_at, updated_at
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ",
        )?;
        for item in items {
            stmt.execute(params![
                item.id,
                note_id,
                item.text,
                i32::from(item.is_checked),
                item.position,
                item.original_position,
                item.created_at,
                item.updated_at,
            ])?;
        }
        Ok(())
    }

    pub fn load_settings(&self) -> Result<AppSettings, DbError> {
        let settings = self
            .conn
            .query_row(
                "
                SELECT launch_on_startup, start_minimized, restore_open_notes,
                       show_notes_automatically, default_color, default_reminder_min,
                       theme_mode, time_format, date_format, week_start_sunday
                FROM app_settings
                WHERE id = 1
                ",
                [],
                |row| {
                    let launch: i32 = row.get(0)?;
                    let start_min: i32 = row.get(1)?;
                    let restore: i32 = row.get(2)?;
                    let show_auto: i32 = row.get(3)?;
                    let color_str: String = row.get(4)?;
                    let def_rem: Option<i32> = row.get(5)?;
                    let theme_str: String = row.get(6)?;
                    let time_str: String = row.get(7)?;
                    let date_str: String = row.get(8)?;
                    let week_sun: i32 = row.get(9)?;
                    Ok(AppSettings {
                        launch_on_startup: launch != 0,
                        start_minimized: start_min != 0,
                        restore_open_notes: restore != 0,
                        show_notes_automatically: show_auto != 0,
                        default_color: NoteColor::from_db(&color_str),
                        default_reminder_min: def_rem,
                        theme_mode: ThemeMode::from_db(&theme_str),
                        time_format: TimeFormat::from_db(&time_str),
                        date_format: DateFormat::from_db(&date_str),
                        week_start_sunday: week_sun != 0,
                    })
                },
            )
            .optional()?;

        Ok(settings.unwrap_or_default())
    }

    pub fn save_settings(&mut self, settings: &AppSettings) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        Self::save_settings_tx(&tx, settings)?;
        tx.commit()?;
        Ok(())
    }

    fn save_settings_tx(tx: &Transaction<'_>, settings: &AppSettings) -> Result<(), DbError> {
        tx.execute(
            "
            INSERT INTO app_settings (
                id, launch_on_startup, start_minimized, restore_open_notes,
                show_notes_automatically, default_color, default_reminder_min,
                theme_mode, time_format, date_format, week_start_sunday
            )
            VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            ON CONFLICT(id) DO UPDATE SET
                launch_on_startup        = excluded.launch_on_startup,
                start_minimized          = excluded.start_minimized,
                restore_open_notes       = excluded.restore_open_notes,
                show_notes_automatically = excluded.show_notes_automatically,
                default_color            = excluded.default_color,
                default_reminder_min     = excluded.default_reminder_min,
                theme_mode               = excluded.theme_mode,
                time_format              = excluded.time_format,
                date_format              = excluded.date_format,
                week_start_sunday        = excluded.week_start_sunday
            ",
            params![
                i32::from(settings.launch_on_startup),
                i32::from(settings.start_minimized),
                i32::from(settings.restore_open_notes),
                i32::from(settings.show_notes_automatically),
                settings.default_color.as_str(),
                settings.default_reminder_min,
                settings.theme_mode.as_str(),
                settings.time_format.as_str(),
                settings.date_format.as_str(),
                i32::from(settings.week_start_sunday),
            ],
        )?;
        Ok(())
    }

    pub fn save_calendar_schedule(
        &mut self,
        schedule: &CalendarSchedule,
        reminders: &[CalendarReminder],
    ) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        Self::upsert_calendar_schedule_tx(&tx, schedule)?;
        Self::replace_calendar_reminders_tx(&tx, &schedule.id, reminders)?;
        {
            let mut stmt = tx.prepare_cached("UPDATE notes SET updated_at = ?1 WHERE id = ?2")?;
            stmt.execute(params![now_unix_secs(), schedule.note_id])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_calendar_schedule(&mut self, schedule_id: &str) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM calendar_schedules WHERE id = ?1",
            params![schedule_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn list_calendar_schedules_for_note(
        &self,
        note_id: &str,
    ) -> Result<Vec<(CalendarSchedule, Vec<CalendarReminder>)>, DbError> {
        let mut stmt = self.conn.prepare_cached(
            "
            SELECT id, note_id, title, description, start_datetime, end_datetime,
                   is_all_day, timezone, recurrence_rule, recurrence_end_date,
                   recurrence_count, parent_schedule_id, exception_date, is_cancelled,
                   created_at, updated_at
            FROM calendar_schedules
            WHERE note_id = ?1 AND is_cancelled = 0
            ORDER BY start_datetime ASC, title ASC
            ",
        )?;
        let rows = stmt.query_map(params![note_id], Self::row_to_calendar_schedule)?;
        let mut schedules = Vec::new();
        for row in rows {
            schedules.push(row?);
        }
        self.attach_reminders_batch(schedules)
    }

    pub fn list_all_calendar_schedules(
        &self,
    ) -> Result<Vec<CalendarScheduleWithReminders>, DbError> {
        let mut stmt = self.conn.prepare_cached(
            "
            SELECT id, note_id, title, description, start_datetime, end_datetime,
                   is_all_day, timezone, recurrence_rule, recurrence_end_date,
                   recurrence_count, parent_schedule_id, exception_date, is_cancelled,
                   created_at, updated_at
            FROM calendar_schedules
            ORDER BY start_datetime ASC, created_at ASC
            ",
        )?;
        let rows = stmt.query_map([], Self::row_to_calendar_schedule)?;
        let mut schedules = Vec::new();
        for row in rows {
            schedules.push(row?);
        }
        let paired = self.attach_reminders_batch(schedules)?;
        Ok(paired
            .into_iter()
            .map(|(schedule, reminders)| CalendarScheduleWithReminders {
                schedule,
                reminders,
            })
            .collect())
    }

    pub fn list_all_calendar_schedules_active(
        &self,
    ) -> Result<Vec<(CalendarSchedule, Vec<CalendarReminder>)>, DbError> {
        let mut stmt = self.conn.prepare_cached(
            "
            SELECT id, note_id, title, description, start_datetime, end_datetime,
                   is_all_day, timezone, recurrence_rule, recurrence_end_date,
                   recurrence_count, parent_schedule_id, exception_date, is_cancelled,
                   created_at, updated_at
            FROM calendar_schedules
            WHERE is_cancelled = 0
            ORDER BY start_datetime ASC, title ASC
            ",
        )?;
        let rows = stmt.query_map([], Self::row_to_calendar_schedule)?;
        let mut schedules = Vec::new();
        for row in rows {
            schedules.push(row?);
        }
        self.attach_reminders_batch(schedules)
    }

    pub fn upsert_synced_events(
        &mut self,
        note_id: &str,
        events: &[SyncedExternalEvent],
    ) -> Result<SyncApplyStats, DbError> {
        let mut stats = SyncApplyStats::default();
        let now = now_unix_secs();
        let tx = self.conn.transaction()?;

        for ev in events {
            let provider = ev.provider.as_str();
            let existing_id: Option<String> = tx
                .query_row(
                    "SELECT schedule_id FROM calendar_sync \
                     WHERE provider = ?1 AND external_calendar_id = ?2 AND external_event_id = ?3",
                    params![provider, ev.external_calendar_id, ev.external_event_id],
                    |row| row.get(0),
                )
                .optional()?;

            if let Some(schedule_id) = existing_id {
                if ev.is_cancelled {
                    tx.execute(
                        "UPDATE calendar_schedules \
                         SET is_cancelled = 1, updated_at = ?1 WHERE id = ?2",
                        params![now, schedule_id],
                    )?;
                    stats.cancelled += 1;
                } else {
                    tx.execute(
                        "
                        UPDATE calendar_schedules SET
                            title          = ?1,
                            description    = ?2,
                            start_datetime = ?3,
                            end_datetime   = ?4,
                            is_all_day     = ?5,
                            timezone       = ?6,
                            is_cancelled   = 0,
                            updated_at     = ?7
                        WHERE id = ?8
                        ",
                        params![
                            ev.title,
                            ev.description,
                            ev.start_datetime,
                            ev.end_datetime,
                            i32::from(ev.is_all_day),
                            ev.timezone,
                            now,
                            schedule_id,
                        ],
                    )?;
                    if let Some(min) = ev.reminder_minutes {
                        let rem = CalendarReminder::new(&schedule_id, min);
                        Self::replace_calendar_reminders_tx(&tx, &schedule_id, &[rem])?;
                    }
                    stats.updated += 1;
                }

                tx.execute(
                    "
                    UPDATE calendar_sync SET
                        external_updated_at = ?1,
                        last_synced_at      = ?2,
                        sync_status         = 'synced',
                        sync_error          = NULL
                    WHERE provider = ?3 AND external_calendar_id = ?4 AND external_event_id = ?5
                    ",
                    params![
                        ev.external_updated_at,
                        now,
                        provider,
                        ev.external_calendar_id,
                        ev.external_event_id,
                    ],
                )?;
            } else if !ev.is_cancelled {
                let schedule_id = Uuid::new_v4().to_string();
                let sched = CalendarSchedule {
                    id: schedule_id.clone(),
                    note_id: note_id.to_string(),
                    title: ev.title.clone(),
                    description: ev.description.clone(),
                    start_datetime: ev.start_datetime.clone(),
                    end_datetime: ev.end_datetime.clone(),
                    is_all_day: ev.is_all_day,
                    timezone: ev.timezone.clone(),
                    recurrence_rule: None,
                    recurrence_end_date: None,
                    recurrence_count: None,
                    parent_schedule_id: None,
                    exception_date: None,
                    is_cancelled: false,
                    created_at: now,
                    updated_at: now,
                };
                Self::upsert_calendar_schedule_tx(&tx, &sched)?;
                if let Some(min) = ev.reminder_minutes {
                    let rem = CalendarReminder::new(&schedule_id, min);
                    Self::replace_calendar_reminders_tx(&tx, &schedule_id, &[rem])?;
                }
                tx.execute(
                    "
                    INSERT INTO calendar_sync (
                        id, schedule_id, provider, external_calendar_id, external_event_id,
                        external_updated_at, last_synced_at, sync_status, sync_error
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'synced', NULL)
                    ",
                    params![
                        Uuid::new_v4().to_string(),
                        schedule_id,
                        provider,
                        ev.external_calendar_id,
                        ev.external_event_id,
                        ev.external_updated_at,
                        now,
                    ],
                )?;
                stats.added += 1;
            }
        }

        if stats.added > 0 || stats.updated > 0 || stats.cancelled > 0 {
            tx.execute(
                "UPDATE notes SET updated_at = ?1 WHERE id = ?2",
                params![now, note_id],
            )?;
        }
        tx.commit()?;
        Ok(stats)
    }

    pub fn list_synced_provider_map(&self) -> Result<HashMap<String, String>, DbError> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT schedule_id, provider FROM calendar_sync")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (id, provider) = row?;
            map.insert(id, provider);
        }
        Ok(map)
    }

    fn upsert_calendar_schedule_tx(
        tx: &Transaction<'_>,
        s: &CalendarSchedule,
    ) -> Result<(), DbError> {
        let mut stmt = tx.prepare_cached(
            "
            INSERT INTO calendar_schedules (
                id, note_id, title, description, start_datetime, end_datetime,
                is_all_day, timezone, recurrence_rule, recurrence_end_date,
                recurrence_count, parent_schedule_id, exception_date, is_cancelled,
                created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14,
                ?15, ?16
            )
            ON CONFLICT(id) DO UPDATE SET
                note_id             = excluded.note_id,
                title               = excluded.title,
                description         = excluded.description,
                start_datetime      = excluded.start_datetime,
                end_datetime        = excluded.end_datetime,
                is_all_day          = excluded.is_all_day,
                timezone            = excluded.timezone,
                recurrence_rule     = excluded.recurrence_rule,
                recurrence_end_date = excluded.recurrence_end_date,
                recurrence_count    = excluded.recurrence_count,
                parent_schedule_id  = excluded.parent_schedule_id,
                exception_date      = excluded.exception_date,
                is_cancelled        = excluded.is_cancelled,
                updated_at          = excluded.updated_at
            ",
        )?;
        stmt.execute(params![
            s.id,
            s.note_id,
            s.title,
            s.description,
            s.start_datetime,
            s.end_datetime,
            i32::from(s.is_all_day),
            s.timezone,
            s.recurrence_rule,
            s.recurrence_end_date,
            s.recurrence_count,
            s.parent_schedule_id,
            s.exception_date,
            i32::from(s.is_cancelled),
            s.created_at,
            s.updated_at,
        ])?;
        Ok(())
    }

    fn replace_calendar_reminders_tx(
        tx: &Transaction<'_>,
        schedule_id: &str,
        reminders: &[CalendarReminder],
    ) -> Result<(), DbError> {
        {
            let mut del =
                tx.prepare_cached("DELETE FROM calendar_reminders WHERE schedule_id = ?1")?;
            del.execute(params![schedule_id])?;
        }
        if reminders.is_empty() {
            return Ok(());
        }
        let mut stmt = tx.prepare_cached(
            "
            INSERT INTO calendar_reminders (
                id, schedule_id, reminder_offset_min, notification_status, notified_at
            ) VALUES (?1, ?2, ?3, ?4, ?5)
            ",
        )?;
        for rem in reminders {
            stmt.execute(params![
                rem.id,
                schedule_id,
                rem.reminder_offset_min,
                rem.notification_status,
                rem.notified_at,
            ])?;
        }
        Ok(())
    }

    fn attach_reminders_batch(
        &self,
        schedules: Vec<CalendarSchedule>,
    ) -> Result<Vec<(CalendarSchedule, Vec<CalendarReminder>)>, DbError> {
        if schedules.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<&str> = schedules.iter().map(|s| s.id.as_str()).collect();
        let placeholders = std::iter::repeat_n("?", ids.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "
            SELECT id, schedule_id, reminder_offset_min, notification_status, notified_at
            FROM calendar_reminders
            WHERE schedule_id IN ({placeholders})
            ORDER BY reminder_offset_min ASC
            "
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter()), |row| {
            Ok(CalendarReminder {
                id: row.get(0)?,
                schedule_id: row.get(1)?,
                reminder_offset_min: row.get(2)?,
                notification_status: row.get(3)?,
                notified_at: row.get(4)?,
            })
        })?;
        let mut grouped: HashMap<String, Vec<CalendarReminder>> = HashMap::new();
        for row in rows {
            let rem = row?;
            grouped
                .entry(rem.schedule_id.clone())
                .or_default()
                .push(rem);
        }
        Ok(schedules
            .into_iter()
            .map(|s| {
                let rems = grouped.remove(&s.id).unwrap_or_default();
                (s, rems)
            })
            .collect())
    }

    fn row_to_calendar_schedule(row: &rusqlite::Row<'_>) -> rusqlite::Result<CalendarSchedule> {
        Ok(CalendarSchedule {
            id: row.get(0)?,
            note_id: row.get(1)?,
            title: row.get(2)?,
            description: row.get(3)?,
            start_datetime: row.get(4)?,
            end_datetime: row.get(5)?,
            is_all_day: row.get::<_, i32>(6)? != 0,
            timezone: row.get(7)?,
            recurrence_rule: row.get(8)?,
            recurrence_end_date: row.get(9)?,
            recurrence_count: row.get(10)?,
            parent_schedule_id: row.get(11)?,
            exception_date: row.get(12)?,
            is_cancelled: row.get::<_, i32>(13)? != 0,
            created_at: row.get(14)?,
            updated_at: row.get(15)?,
        })
    }

    pub fn export_backup(&self, path: &Path) -> Result<(), DbError> {
        let mut active = self.list_notes(false, None)?;
        let archived = self.list_notes(true, None)?;
        active.extend(archived);

        let bundle = BackupBundle {
            schema_version: CURRENT_BACKUP_SCHEMA_VERSION,
            exported_at: now_unix_secs(),
            settings: self.load_settings()?,
            notes: active,
            calendar_schedules: self.list_all_calendar_schedules()?,
        };

        let json = serde_json::to_string_pretty(&bundle)?;
        fs::write(path, json)?;
        Ok(())
    }

    /// Imports a JSON backup (schema v1, v2, or v3) atomically; returns restored note count.
    /// OAuth credentials and external sync metadata are intentionally never imported.
    pub fn import_backup(&mut self, path: &Path) -> Result<usize, DbError> {
        let raw = fs::read_to_string(path)?;
        let bundle: BackupBundle = serde_json::from_str(&raw)?;

        if bundle.schema_version == 0 || bundle.schema_version > CURRENT_BACKUP_SCHEMA_VERSION {
            return Err(DbError::InvalidBackup(format!(
                "Unsupported backup schema version {}",
                bundle.schema_version
            )));
        }

        let tx = self.conn.transaction()?;
        Self::save_settings_tx(&tx, &bundle.settings)?;

        let count = bundle.notes.len();
        for entry in &bundle.notes {
            Self::upsert_note_tx(&tx, &entry.note)?;
            if matches!(entry.note.note_type, NoteType::List | NoteType::Checklist) {
                let mut normalized = entry.items.clone();
                if bundle.schema_version < 2 {
                    for item in &mut normalized {
                        if item.original_position == 0 && item.position != 0 {
                            item.original_position = item.position;
                        }
                    }
                }
                Self::replace_checklist_items_tx(&tx, &entry.note.id, &normalized)?;
            }
        }
        for cal_entry in &bundle.calendar_schedules {
            Self::upsert_calendar_schedule_tx(&tx, &cal_entry.schedule)?;
            Self::replace_calendar_reminders_tx(&tx, &cal_entry.schedule.id, &cal_entry.reminders)?;
        }
        tx.commit()?;
        Ok(count)
    }

    fn attach_items_batch(&self, notes: Vec<Note>) -> Result<Vec<NoteWithItems>, DbError> {
        if notes.is_empty() {
            return Ok(Vec::new());
        }

        let item_note_ids: Vec<&str> = notes
            .iter()
            .filter(|n| matches!(n.note_type, NoteType::List | NoteType::Checklist))
            .map(|n| n.id.as_str())
            .collect();

        if item_note_ids.is_empty() {
            return Ok(notes
                .into_iter()
                .map(|note| NoteWithItems {
                    note,
                    items: Vec::new(),
                })
                .collect());
        }

        let placeholders = std::iter::repeat_n("?", item_note_ids.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "
            SELECT id, note_id, text, is_checked, position, original_position, created_at, updated_at
            FROM checklist_items
            WHERE note_id IN ({placeholders})
            ORDER BY is_checked ASC, position ASC, original_position ASC, created_at ASC
            "
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(item_note_ids.iter()),
            Self::row_to_checklist_item,
        )?;
        let mut grouped: HashMap<String, Vec<ChecklistItem>> = HashMap::new();
        for row in rows {
            let item = row?;
            grouped.entry(item.note_id.clone()).or_default().push(item);
        }

        Ok(notes
            .into_iter()
            .map(|note| {
                let items = grouped.remove(&note.id).unwrap_or_default();
                NoteWithItems { note, items }
            })
            .collect())
    }

    fn row_to_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
        let formatting_json: String = row.get(3)?;
        let formatting: Vec<TextSpan> = serde_json::from_str(&formatting_json).unwrap_or_default();
        let note_type_str: String = row.get(4)?;
        let list_style_str: String = row.get(5)?;
        let color_str: String = row.get(6)?;

        Ok(Note {
            id: row.get(0)?,
            title: row.get(1)?,
            content: row.get(2)?,
            formatting,
            note_type: NoteType::from_db(&note_type_str),
            list_style: ListStyle::from_db(&list_style_str),
            color: NoteColor::from_db(&color_str),
            pos_x: row.get(7)?,
            pos_y: row.get(8)?,
            width: row.get(9)?,
            height: row.get(10)?,
            is_open: row.get::<_, i32>(11)? != 0,
            is_minimized: row.get::<_, i32>(12)? != 0,
            is_pinned: row.get::<_, i32>(13)? != 0,
            always_on_top: row.get::<_, i32>(14)? != 0,
            is_archived: row.get::<_, i32>(15)? != 0,
            created_at: row.get(16)?,
            updated_at: row.get(17)?,
        })
    }

    fn row_to_checklist_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChecklistItem> {
        Ok(ChecklistItem {
            id: row.get(0)?,
            note_id: row.get(1)?,
            text: row.get(2)?,
            is_checked: row.get::<_, i32>(3)? != 0,
            position: row.get(4)?,
            original_position: row.get(5)?,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::FormatTag;
    use std::time::Instant;
    use uuid::Uuid;

    #[test]
    fn migrations_and_crud_work() {
        let mut db = Database::open_in_memory().expect("in-memory db");

        let mut note = Note::new(NoteType::Text, NoteColor::Blue);
        note.title = "Ubuntu Notes".into();
        note.content = "Hello GTK4".into();
        note.formatting.push(TextSpan {
            start: 0,
            end: 5,
            tag: FormatTag::H1,
            url: None,
        });
        note.formatting.push(TextSpan {
            start: 6,
            end: 10,
            tag: FormatTag::Link,
            url: Some("https://gtk.org".into()),
        });
        note.is_pinned = true;

        db.create_note(&note).expect("create note");

        let loaded = db
            .get_note_with_items(&note.id)
            .expect("query note")
            .expect("note exists");
        assert_eq!(loaded.note.title, "Ubuntu Notes");
        assert_eq!(loaded.note.color, NoteColor::Blue);
        assert_eq!(loaded.note.formatting.len(), 2);
        assert_eq!(
            loaded.note.formatting[1].url.as_deref(),
            Some("https://gtk.org")
        );
        assert!(loaded.note.is_pinned);

        let search_hits = db.list_notes(false, Some("gtk4")).expect("search notes");
        assert_eq!(search_hits.len(), 1);
    }

    #[test]
    fn list_note_and_style_persist() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let mut note = Note::new(NoteType::List, NoteColor::Purple);
        note.title = "Groceries".into();
        note.list_style = ListStyle::Numbered;
        db.create_note(&note).expect("create list note");

        let item1 = ChecklistItem::new(&note.id, "Apples", 0);
        let item2 = ChecklistItem::new(&note.id, "Bread", 1);
        db.save_checklist_items(&note.id, &[item1, item2])
            .expect("save list items");

        let loaded = db
            .get_note_with_items(&note.id)
            .expect("load list")
            .expect("exists");
        assert_eq!(loaded.note.note_type, NoteType::List);
        assert_eq!(loaded.note.list_style, ListStyle::Numbered);
        assert_eq!(loaded.items.len(), 2);
        assert_eq!(loaded.items[0].text, "Apples");
        assert_eq!(loaded.items[1].text, "Bread");

        let listed = db.list_notes(false, Some("bread")).expect("search list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].items.len(), 2);
    }

    #[test]
    fn migrate_v2_database_preserves_all_notes_and_items() {
        let tmp = std::env::temp_dir().join(format!("stickly_mig_v2_{}.db", Uuid::new_v4()));
        {
            let conn = Connection::open(&tmp).expect("create v2 db");
            conn.execute_batch(
                "
                PRAGMA foreign_keys = ON;
                CREATE TABLE notes (
                    id              TEXT PRIMARY KEY,
                    title           TEXT NOT NULL DEFAULT '',
                    content         TEXT NOT NULL DEFAULT '',
                    formatting_json TEXT NOT NULL DEFAULT '[]',
                    note_type       TEXT NOT NULL CHECK (note_type IN ('text', 'checklist')),
                    color           TEXT NOT NULL CHECK (color IN ('yellow', 'blue', 'green', 'pink', 'purple', 'white')),
                    pos_x           INTEGER,
                    pos_y           INTEGER,
                    width           INTEGER NOT NULL DEFAULT 260,
                    height          INTEGER NOT NULL DEFAULT 280,
                    is_open         INTEGER NOT NULL DEFAULT 1,
                    is_minimized    INTEGER NOT NULL DEFAULT 0,
                    is_pinned       INTEGER NOT NULL DEFAULT 0,
                    always_on_top   INTEGER NOT NULL DEFAULT 0,
                    is_archived     INTEGER NOT NULL DEFAULT 0,
                    created_at      INTEGER NOT NULL,
                    updated_at      INTEGER NOT NULL
                );
                CREATE TABLE checklist_items (
                    id          TEXT PRIMARY KEY,
                    note_id     TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
                    text        TEXT NOT NULL,
                    is_checked  INTEGER NOT NULL DEFAULT 0,
                    position    INTEGER NOT NULL DEFAULT 0,
                    created_at  INTEGER NOT NULL,
                    updated_at  INTEGER NOT NULL
                );
                CREATE TABLE app_settings (
                    id                       INTEGER PRIMARY KEY CHECK (id = 1),
                    launch_on_startup        INTEGER NOT NULL DEFAULT 0,
                    start_minimized          INTEGER NOT NULL DEFAULT 0,
                    restore_open_notes       INTEGER NOT NULL DEFAULT 1,
                    show_notes_automatically INTEGER NOT NULL DEFAULT 1,
                    default_color            TEXT NOT NULL DEFAULT 'yellow'
                );
                INSERT INTO app_settings VALUES (1, 1, 0, 1, 1, 'blue');
                INSERT INTO notes VALUES (
                    'n-text', 'Legacy Text', 'Old bold text',
                    '[{\"start\":4,\"end\":8,\"tag\":\"bold\"}]',
                    'text', 'yellow', 100, 120, 300, 260, 1, 0, 1, 0, 0, 1000, 1000
                );
                INSERT INTO notes VALUES (
                    'n-check', 'Legacy Checklist', '', '[]',
                    'checklist', 'green', NULL, NULL, 260, 280, 1, 0, 0, 0, 0, 1001, 1001
                );
                INSERT INTO checklist_items VALUES ('i-1', 'n-check', 'Task A', 0, 0, 1001, 1001);
                INSERT INTO checklist_items VALUES ('i-2', 'n-check', 'Task B', 1, 1, 1001, 1001);
                PRAGMA user_version = 2;
                ",
            )
            .expect("seed v2 db");
        }

        let mut db = Database::open_at(&tmp).expect("migrate v2 to v3");
        let text_note = db
            .get_note_with_items("n-text")
            .expect("load text")
            .expect("text exists");
        assert_eq!(text_note.note.title, "Legacy Text");
        assert_eq!(text_note.note.formatting.len(), 1);
        assert_eq!(text_note.note.formatting[0].tag, FormatTag::Bold);
        assert_eq!(text_note.note.formatting[0].url, None);
        assert_eq!(text_note.note.list_style, ListStyle::Bullet);

        let check_note = db
            .get_note_with_items("n-check")
            .expect("load checklist")
            .expect("checklist exists");
        assert_eq!(check_note.items.len(), 2);
        assert_eq!(check_note.items[0].text, "Task A");
        assert_eq!(check_note.items[0].original_position, 0);
        assert_eq!(check_note.items[1].text, "Task B");
        assert_eq!(check_note.items[1].original_position, 1);

        // Verify new 'list' note type is allowed after rebuild
        let list_note = Note::new(NoteType::List, NoteColor::White);
        db.create_note(&list_note)
            .expect("create list after migration");

        drop(db);
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(tmp.with_extension("db-wal"));
        let _ = fs::remove_file(tmp.with_extension("db-shm"));
    }

    #[test]
    fn checklist_ordering_and_cascade_delete() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let note = Note::new(NoteType::Checklist, NoteColor::Green);
        db.create_note(&note).expect("create checklist note");

        let mut item1 = ChecklistItem::new(&note.id, "Buy milk", 0);
        let item2 = ChecklistItem::new(&note.id, "Call dentist", 1);
        item1.is_checked = true;

        db.save_checklist_items(&note.id, &[item1, item2])
            .expect("save items");

        let loaded = db
            .get_note_with_items(&note.id)
            .expect("load note")
            .expect("exists");
        assert_eq!(loaded.items.len(), 2);
        // Pending item comes first, completed item moves to bottom
        assert_eq!(loaded.items[0].text, "Call dentist");
        assert_eq!(loaded.items[1].text, "Buy milk");

        db.delete_note(&note.id).expect("delete note");
        assert!(db
            .get_checklist_items(&note.id)
            .expect("items empty")
            .is_empty());
    }

    #[test]
    fn backup_export_and_import_roundtrip_and_v1_compat() {
        let mut db = Database::open_in_memory().expect("db1");
        let mut note = Note::new(NoteType::Text, NoteColor::Pink);
        note.title = "Backup Test".into();
        note.content = "Link here".into();
        note.formatting.push(TextSpan {
            start: 0,
            end: 4,
            tag: FormatTag::Link,
            url: Some("https://example.com".into()),
        });
        db.create_note(&note).expect("create");

        let mut list = Note::new(NoteType::List, NoteColor::Blue);
        list.title = "List Backup".into();
        list.list_style = ListStyle::Numbered;
        db.create_note(&list).expect("create list");
        db.save_checklist_items(&list.id, &[ChecklistItem::new(&list.id, "Item 1", 0)])
            .expect("save list item");

        let tmp = std::env::temp_dir().join(format!("stickly_test_{}.json", Uuid::new_v4()));
        db.export_backup(&tmp).expect("export");

        let mut db2 = Database::open_in_memory().expect("db2");
        let imported = db2.import_backup(&tmp).expect("import");
        assert_eq!(imported, 2);

        let restored = db2
            .get_note_with_items(&note.id)
            .expect("query")
            .expect("restored");
        assert_eq!(restored.note.title, "Backup Test");
        assert_eq!(
            restored.note.formatting[0].url.as_deref(),
            Some("https://example.com")
        );

        let restored_list = db2
            .get_note_with_items(&list.id)
            .expect("query list")
            .expect("restored list");
        assert_eq!(restored_list.note.note_type, NoteType::List);
        assert_eq!(restored_list.note.list_style, ListStyle::Numbered);
        assert_eq!(restored_list.items.len(), 1);

        let _ = fs::remove_file(tmp);
    }

    #[test]
    fn measure_save_latency_1_and_20_notes() {
        let tmp = std::env::temp_dir().join(format!("stickly_perf_{}.db", Uuid::new_v4()));
        let mut db = Database::open_at(&tmp).expect("open temp WAL db");

        let mut note = Note::new(NoteType::Text, NoteColor::Yellow);
        note.title = "Benchmark".into();
        note.content = "Measuring single-note WAL commit time.".into();

        let t0 = Instant::now();
        db.save_note_with_items(&note, None).expect("save 1 note");
        let single_us = t0.elapsed().as_micros();

        let mut batch = Vec::with_capacity(20);
        for idx in 0..20 {
            let mut n = Note::new(NoteType::Text, NoteColor::Blue);
            n.title = format!("Note {idx}");
            n.content = "Batch shutdown flush measurement.".into();
            batch.push((n, None));
        }

        let t1 = Instant::now();
        db.save_notes_batch(&batch).expect("save 20 notes batch");
        let batch_us = t1.elapsed().as_micros();

        println!(
            "SQLite WAL save latency -> 1 note: {} us, 20 notes batch: {} us",
            single_us, batch_us
        );

        drop(db);
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(tmp.with_extension("db-wal"));
        let _ = fs::remove_file(tmp.with_extension("db-shm"));
    }

    #[test]
    fn startup_settings_persist_across_reopen() {
        let tmp = std::env::temp_dir().join(format!("stickly_settings_{}.db", Uuid::new_v4()));
        {
            let mut db = Database::open_at(&tmp).expect("open db");
            let settings = AppSettings {
                launch_on_startup: true,
                start_minimized: true,
                restore_open_notes: false,
                show_notes_automatically: false,
                default_color: NoteColor::Purple,
                default_reminder_min: Some(30),
                theme_mode: ThemeMode::Dark,
                time_format: TimeFormat::H24,
                date_format: DateFormat::Iso,
                week_start_sunday: true,
            };
            db.save_settings(&settings).expect("save settings");
        }
        {
            let db = Database::open_at(&tmp).expect("reopen db");
            let loaded = db.load_settings().expect("load settings");
            assert!(loaded.launch_on_startup);
            assert!(loaded.start_minimized);
            assert!(!loaded.restore_open_notes);
            assert!(!loaded.show_notes_automatically);
            assert_eq!(loaded.default_color, NoteColor::Purple);
            assert_eq!(loaded.default_reminder_min, Some(30));
            assert_eq!(loaded.theme_mode, ThemeMode::Dark);
            assert_eq!(loaded.time_format, TimeFormat::H24);
            assert_eq!(loaded.date_format, DateFormat::Iso);
            assert!(loaded.week_start_sunday);
        }
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(tmp.with_extension("db-wal"));
        let _ = fs::remove_file(tmp.with_extension("db-shm"));
    }

    #[test]
    fn calendar_note_schedules_and_backup_roundtrip() {
        let mut db = Database::open_in_memory().expect("db1");
        let cal = Note::new(NoteType::Calendar, NoteColor::Blue);
        db.create_note(&cal).expect("create calendar note");

        let sched = CalendarSchedule {
            id: "sched-1".into(),
            note_id: cal.id.clone(),
            title: "Monthly Review".into(),
            description: "Prepare slides".into(),
            start_datetime: "2026-12-26T14:00".into(),
            end_datetime: "2026-12-26T15:00".into(),
            is_all_day: false,
            timezone: "UTC".into(),
            recurrence_rule: Some("FREQ=MONTHLY;BYMONTHDAY=26".into()),
            recurrence_end_date: None,
            recurrence_count: None,
            parent_schedule_id: None,
            exception_date: None,
            is_cancelled: false,
            created_at: 100,
            updated_at: 100,
        };
        let rem = CalendarReminder::new(&sched.id, 15);
        db.save_calendar_schedule(&sched, &[rem])
            .expect("save schedule");

        let loaded = db
            .list_calendar_schedules_for_note(&cal.id)
            .expect("list schedules");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].0.title, "Monthly Review");
        assert_eq!(loaded[0].1.len(), 1);
        assert_eq!(loaded[0].1[0].reminder_offset_min, 15);

        let tmp = std::env::temp_dir().join(format!("stickly_cal_bak_{}.json", Uuid::new_v4()));
        db.export_backup(&tmp).expect("export v3 backup");

        let mut db2 = Database::open_in_memory().expect("db2");
        db2.import_backup(&tmp).expect("import v3 backup");
        let restored = db2
            .list_calendar_schedules_for_note(&cal.id)
            .expect("load restored schedules");
        assert_eq!(restored.len(), 1);
        assert_eq!(
            restored[0].0.recurrence_rule.as_deref(),
            Some("FREQ=MONTHLY;BYMONTHDAY=26")
        );
        assert_eq!(restored[0].1.len(), 1);

        // Cascade delete removes schedules when parent Calendar Note is deleted
        db2.delete_note(&cal.id).expect("delete calendar note");
        assert!(db2
            .list_calendar_schedules_for_note(&cal.id)
            .expect("empty after delete")
            .is_empty());

        let _ = fs::remove_file(tmp);
    }

    #[test]
    fn migrate_v3_database_preserves_notes_and_adds_calendar() {
        let tmp = std::env::temp_dir().join(format!("stickly_mig_v3_{}.db", Uuid::new_v4()));
        {
            let conn = Connection::open(&tmp).expect("create v3 db");
            conn.execute_batch(
                "
                CREATE TABLE notes (
                    id              TEXT PRIMARY KEY,
                    title           TEXT NOT NULL DEFAULT '',
                    content         TEXT NOT NULL DEFAULT '',
                    formatting_json TEXT NOT NULL DEFAULT '[]',
                    note_type       TEXT NOT NULL CHECK (note_type IN ('text', 'list', 'checklist')),
                    list_style      TEXT NOT NULL DEFAULT 'bullet' CHECK (list_style IN ('bullet', 'numbered')),
                    color           TEXT NOT NULL CHECK (color IN ('yellow', 'blue', 'green', 'pink', 'purple', 'white')),
                    pos_x           INTEGER,
                    pos_y           INTEGER,
                    width           INTEGER NOT NULL DEFAULT 280,
                    height          INTEGER NOT NULL DEFAULT 290,
                    is_open         INTEGER NOT NULL DEFAULT 1,
                    is_minimized    INTEGER NOT NULL DEFAULT 0,
                    is_pinned       INTEGER NOT NULL DEFAULT 0,
                    always_on_top   INTEGER NOT NULL DEFAULT 0,
                    is_archived     INTEGER NOT NULL DEFAULT 0,
                    created_at      INTEGER NOT NULL,
                    updated_at      INTEGER NOT NULL
                );
                CREATE TABLE checklist_items (
                    id                TEXT PRIMARY KEY,
                    note_id           TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
                    text              TEXT NOT NULL,
                    is_checked        INTEGER NOT NULL DEFAULT 0,
                    position          INTEGER NOT NULL DEFAULT 0,
                    original_position INTEGER NOT NULL DEFAULT 0,
                    created_at        INTEGER NOT NULL,
                    updated_at        INTEGER NOT NULL
                );
                CREATE TABLE app_settings (
                    id                       INTEGER PRIMARY KEY CHECK (id = 1),
                    launch_on_startup        INTEGER NOT NULL DEFAULT 0,
                    start_minimized          INTEGER NOT NULL DEFAULT 0,
                    restore_open_notes       INTEGER NOT NULL DEFAULT 1,
                    show_notes_automatically INTEGER NOT NULL DEFAULT 1,
                    default_color            TEXT NOT NULL DEFAULT 'yellow'
                );
                INSERT INTO app_settings VALUES (1, 0, 0, 1, 1, 'yellow');
                INSERT INTO notes VALUES (
                    'n-list', 'Old List', '', '[]', 'list', 'numbered', 'green',
                    NULL, NULL, 280, 290, 1, 0, 0, 0, 0, 1000, 1000
                );
                INSERT INTO checklist_items VALUES ('ci-1', 'n-list', 'Milk', 0, 0, 0, 1000, 1000);
                PRAGMA user_version = 3;
                ",
            )
            .expect("seed v3 db");
        }

        let mut db = Database::open_at(&tmp).expect("migrate v3 to v4");
        let existing = db
            .get_note_with_items("n-list")
            .expect("load list")
            .expect("list preserved");
        assert_eq!(existing.note.list_style, ListStyle::Numbered);
        assert_eq!(existing.items.len(), 1);

        let cal = Note::new(NoteType::Calendar, NoteColor::Yellow);
        db.create_note(&cal)
            .expect("create calendar note after v4 migration");

        drop(db);
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(tmp.with_extension("db-wal"));
        let _ = fs::remove_file(tmp.with_extension("db-shm"));
    }

    #[test]
    fn upsert_synced_events_inserts_updates_cancels_and_preserves_local() {
        use crate::oauth::CalendarProvider;

        let mut db = Database::open_in_memory().expect("open in-memory");
        let cal = Note::new(NoteType::Calendar, NoteColor::Yellow);
        db.create_note(&cal).expect("create cal note");

        let local = CalendarSchedule {
            id: "local-1".to_string(),
            note_id: cal.id.clone(),
            title: "Local Dentist".to_string(),
            description: String::new(),
            start_datetime: "2026-12-27T09:00".to_string(),
            end_datetime: "2026-12-27T10:00".to_string(),
            is_all_day: false,
            timezone: "UTC".to_string(),
            recurrence_rule: None,
            recurrence_end_date: None,
            recurrence_count: None,
            parent_schedule_id: None,
            exception_date: None,
            is_cancelled: false,
            created_at: 100,
            updated_at: 100,
        };
        db.save_calendar_schedule(&local, &[])
            .expect("save local schedule");

        let ev = SyncedExternalEvent {
            provider: CalendarProvider::Google,
            external_calendar_id: "primary".to_string(),
            external_event_id: "g-evt-1".to_string(),
            external_updated_at: Some("2026-12-26T08:00:00Z".to_string()),
            title: "Team Standup".to_string(),
            description: "Daily sync".to_string(),
            start_datetime: "2026-12-26T10:00".to_string(),
            end_datetime: "2026-12-26T10:30".to_string(),
            is_all_day: false,
            timezone: "UTC".to_string(),
            is_cancelled: false,
            reminder_minutes: Some(10),
        };

        let s1 = db
            .upsert_synced_events(&cal.id, std::slice::from_ref(&ev))
            .expect("insert synced");
        assert_eq!(s1.added, 1);
        assert_eq!(s1.updated, 0);

        let mut ev_updated = ev.clone();
        ev_updated.title = "Team Standup (Moved)".to_string();
        let s2 = db
            .upsert_synced_events(&cal.id, &[ev_updated])
            .expect("update synced");
        assert_eq!(s2.added, 0);
        assert_eq!(s2.updated, 1);

        let active = db
            .list_all_calendar_schedules_active()
            .expect("list active");
        assert_eq!(active.len(), 2);
        assert!(active.iter().any(|(s, _)| s.title == "Local Dentist"));
        let synced = active
            .iter()
            .find(|(s, _)| s.title == "Team Standup (Moved)")
            .expect("updated meeting present");
        assert_eq!(synced.1.len(), 1);
        assert_eq!(synced.1[0].reminder_offset_min, 10);

        let providers = db.list_synced_provider_map().expect("provider map");
        assert_eq!(
            providers.get(&synced.0.id).map(String::as_str),
            Some("google")
        );
        assert!(!providers.contains_key("local-1"));

        let mut ev_cancel = ev;
        ev_cancel.is_cancelled = true;
        let s3 = db
            .upsert_synced_events(&cal.id, &[ev_cancel])
            .expect("cancel synced");
        assert_eq!(s3.cancelled, 1);

        let remaining = db.list_all_calendar_schedules_active().expect("remaining");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].0.id, "local-1");
    }
}
