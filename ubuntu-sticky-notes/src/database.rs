use crate::models::{
    now_unix_secs, AppSettings, BackupBundle, ChecklistItem, Note, NoteColor, NoteType,
    NoteWithItems, TextSpan, CURRENT_BACKUP_SCHEMA_VERSION,
};
use gtk4::glib;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

const LATEST_SCHEMA_VERSION: i32 = 2;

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

pub struct Database {
    conn: Connection,
}

impl Database {
    /// Resolves `$XDG_DATA_HOME/stickly/stickly.db` using GLib's XDG data dir.
    pub fn default_db_path() -> PathBuf {
        glib::user_data_dir().join("stickly").join("stickly.db")
    }

    pub fn open_default() -> Result<Self, DbError> {
        Self::open_at(&Self::default_db_path())
    }

    pub fn open_at(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::initialize(conn)
    }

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

    fn migrate(conn: &mut Connection) -> Result<(), DbError> {
        let current_version: i32 =
            conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;

        if current_version >= LATEST_SCHEMA_VERSION {
            return Ok(());
        }

        let tx = conn.transaction()?;

        if current_version < 1 {
            tx.execute_batch(
                "
                CREATE TABLE IF NOT EXISTS notes (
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

                CREATE TABLE IF NOT EXISTS checklist_items (
                    id          TEXT PRIMARY KEY,
                    note_id     TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
                    text        TEXT NOT NULL,
                    is_checked  INTEGER NOT NULL DEFAULT 0,
                    position    INTEGER NOT NULL DEFAULT 0,
                    created_at  INTEGER NOT NULL,
                    updated_at  INTEGER NOT NULL
                );

                CREATE TABLE IF NOT EXISTS app_settings (
                    id                  INTEGER PRIMARY KEY CHECK (id = 1),
                    launch_on_startup   INTEGER NOT NULL DEFAULT 0,
                    restore_open_notes  INTEGER NOT NULL DEFAULT 1,
                    default_color       TEXT NOT NULL DEFAULT 'yellow'
                );

                INSERT OR IGNORE INTO app_settings (id, launch_on_startup, restore_open_notes, default_color)
                VALUES (1, 0, 1, 'yellow');

                CREATE INDEX IF NOT EXISTS idx_notes_open_archived
                    ON notes (is_archived, is_open, is_pinned);
                CREATE INDEX IF NOT EXISTS idx_notes_updated
                    ON notes (updated_at DESC);
                CREATE INDEX IF NOT EXISTS idx_checklist_note_order
                    ON checklist_items (note_id, is_checked, position ASC);
                ",
            )?;
        }

        if current_version < 2 {
            tx.execute_batch(
                "
                ALTER TABLE app_settings ADD COLUMN start_minimized INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE app_settings ADD COLUMN show_notes_automatically INTEGER NOT NULL DEFAULT 1;
                ",
            )?;
        }

        tx.pragma_update(None, "user_version", LATEST_SCHEMA_VERSION)?;
        tx.commit()?;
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

    /// Saves note metadata and optional checklist items inside a single atomic SQLite transaction.
    pub fn save_note_with_items(
        &mut self,
        note: &Note,
        items: Option<&[ChecklistItem]>,
    ) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        Self::upsert_note_tx(&tx, note)?;
        if let Some(checklist_items) = items {
            Self::replace_checklist_items_tx(&tx, &note.id, checklist_items)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Flushes multiple notes and optional checklist items inside one SQLite transaction.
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
            if let Some(checklist_items) = items {
                Self::replace_checklist_items_tx(&tx, &note.id, checklist_items)?;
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
                id, title, content, formatting_json, note_type, color,
                pos_x, pos_y, width, height,
                is_open, is_minimized, is_pinned, always_on_top, is_archived,
                created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15,
                ?16, ?17
            )
            ON CONFLICT(id) DO UPDATE SET
                title           = excluded.title,
                content         = excluded.content,
                formatting_json = excluded.formatting_json,
                note_type       = excluded.note_type,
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
            params![
                note.id,
                note.title,
                note.content,
                formatting_json,
                note.note_type.as_str(),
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
            ],
        )?;
        Ok(())
    }

    pub fn get_note_with_items(&self, note_id: &str) -> Result<Option<NoteWithItems>, DbError> {
        let note = self
            .conn
            .query_row(
                "
                SELECT id, title, content, formatting_json, note_type, color,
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
                SELECT DISTINCT n.id, n.title, n.content, n.formatting_json, n.note_type, n.color,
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
                SELECT id, title, content, formatting_json, note_type, color,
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
            SELECT id, title, content, formatting_json, note_type, color,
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
            SELECT id, note_id, text, is_checked, position, created_at, updated_at
            FROM checklist_items
            WHERE note_id = ?1
            ORDER BY is_checked ASC, position ASC, created_at ASC
            ",
        )?;
        let rows = stmt.query_map(params![note_id], Self::row_to_checklist_item)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    /// Atomically replaces all checklist items for a note and updates its modification timestamp.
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
            INSERT INTO checklist_items (id, note_id, text, is_checked, position, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ",
        )?;
        for item in items {
            stmt.execute(params![
                item.id,
                note_id,
                item.text,
                i32::from(item.is_checked),
                item.position,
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
                SELECT launch_on_startup, start_minimized, restore_open_notes, show_notes_automatically, default_color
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
                    Ok(AppSettings {
                        launch_on_startup: launch != 0,
                        start_minimized: start_min != 0,
                        restore_open_notes: restore != 0,
                        show_notes_automatically: show_auto != 0,
                        default_color: NoteColor::from_db(&color_str),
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
                id, launch_on_startup, start_minimized, restore_open_notes, show_notes_automatically, default_color
            )
            VALUES (1, ?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(id) DO UPDATE SET
                launch_on_startup        = excluded.launch_on_startup,
                start_minimized          = excluded.start_minimized,
                restore_open_notes       = excluded.restore_open_notes,
                show_notes_automatically = excluded.show_notes_automatically,
                default_color            = excluded.default_color
            ",
            params![
                i32::from(settings.launch_on_startup),
                i32::from(settings.start_minimized),
                i32::from(settings.restore_open_notes),
                i32::from(settings.show_notes_automatically),
                settings.default_color.as_str(),
            ],
        )?;
        Ok(())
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
        };

        let json = serde_json::to_string_pretty(&bundle)?;
        fs::write(path, json)?;
        Ok(())
    }

    /// Imports a JSON backup atomically; returns the number of restored notes.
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
            if entry.note.note_type == NoteType::Checklist {
                Self::replace_checklist_items_tx(&tx, &entry.note.id, &entry.items)?;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    fn attach_items_batch(&self, notes: Vec<Note>) -> Result<Vec<NoteWithItems>, DbError> {
        if notes.is_empty() {
            return Ok(Vec::new());
        }

        let checklist_ids: Vec<&str> = notes
            .iter()
            .filter(|n| n.note_type == NoteType::Checklist)
            .map(|n| n.id.as_str())
            .collect();

        if checklist_ids.is_empty() {
            return Ok(notes
                .into_iter()
                .map(|note| NoteWithItems {
                    note,
                    items: Vec::new(),
                })
                .collect());
        }

        let placeholders = std::iter::repeat("?")
            .take(checklist_ids.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "
            SELECT id, note_id, text, is_checked, position, created_at, updated_at
            FROM checklist_items
            WHERE note_id IN ({placeholders})
            ORDER BY is_checked ASC, position ASC, created_at ASC
            "
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(checklist_ids.iter()),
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
        let formatting: Vec<TextSpan> =
            serde_json::from_str(&formatting_json).unwrap_or_default();
        let note_type_str: String = row.get(4)?;
        let color_str: String = row.get(5)?;

        Ok(Note {
            id: row.get(0)?,
            title: row.get(1)?,
            content: row.get(2)?,
            formatting,
            note_type: NoteType::from_db(&note_type_str),
            color: NoteColor::from_db(&color_str),
            pos_x: row.get(6)?,
            pos_y: row.get(7)?,
            width: row.get(8)?,
            height: row.get(9)?,
            is_open: row.get::<_, i32>(10)? != 0,
            is_minimized: row.get::<_, i32>(11)? != 0,
            is_pinned: row.get::<_, i32>(12)? != 0,
            always_on_top: row.get::<_, i32>(13)? != 0,
            is_archived: row.get::<_, i32>(14)? != 0,
            created_at: row.get(15)?,
            updated_at: row.get(16)?,
        })
    }

    fn row_to_checklist_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChecklistItem> {
        Ok(ChecklistItem {
            id: row.get(0)?,
            note_id: row.get(1)?,
            text: row.get(2)?,
            is_checked: row.get::<_, i32>(3)? != 0,
            position: row.get(4)?,
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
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
            tag: FormatTag::Bold,
        });
        note.is_pinned = true;

        db.create_note(&note).expect("create note");

        let loaded = db
            .get_note_with_items(&note.id)
            .expect("query note")
            .expect("note exists");
        assert_eq!(loaded.note.title, "Ubuntu Notes");
        assert_eq!(loaded.note.color, NoteColor::Blue);
        assert_eq!(loaded.note.formatting.len(), 1);
        assert!(loaded.note.is_pinned);

        let search_hits = db
            .list_notes(false, Some("gtk4"))
            .expect("search notes");
        assert_eq!(search_hits.len(), 1);
    }

    #[test]
    fn checklist_ordering_and_cascade_delete() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let note = Note::new(NoteType::Checklist, NoteColor::Green);
        db.create_note(&note).expect("create checklist note");

        let mut item1 = ChecklistItem::new(&note.id, "Buy milk", 0);
        let item2 = ChecklistItem::new(&note.id, "Call dentist", 1);
        item1.is_checked = true;

        db.save_checklist_items(&note.id, &[item1.clone(), item2.clone()])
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
    fn backup_export_and_import_roundtrip() {
        let mut db = Database::open_in_memory().expect("db1");
        let mut note = Note::new(NoteType::Text, NoteColor::Pink);
        note.title = "Backup Test".into();
        note.content = "Important content".into();
        db.create_note(&note).expect("create");

        let tmp = std::env::temp_dir().join(format!("stickly_test_{}.json", Uuid::new_v4()));
        db.export_backup(&tmp).expect("export");

        let mut db2 = Database::open_in_memory().expect("db2");
        let imported = db2.import_backup(&tmp).expect("import");
        assert_eq!(imported, 1);

        let restored = db2
            .get_note_with_items(&note.id)
            .expect("query")
            .expect("restored");
        assert_eq!(restored.note.title, "Backup Test");
        assert_eq!(restored.note.color, NoteColor::Pink);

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
        }
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(tmp.with_extension("db-wal"));
        let _ = fs::remove_file(tmp.with_extension("db-shm"));
    }
}
