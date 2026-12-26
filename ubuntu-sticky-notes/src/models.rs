use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const DEFAULT_NOTE_WIDTH: i32 = 280;
pub const DEFAULT_NOTE_HEIGHT: i32 = 290;
pub const CURRENT_BACKUP_SCHEMA_VERSION: u32 = 2;

/// Returns current Unix timestamp in seconds.
pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteType {
    Text,
    List,
    Checklist,
}

impl NoteType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::List => "list",
            Self::Checklist => "checklist",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Text => "Text Note",
            Self::List => "List Note",
            Self::Checklist => "Checklist",
        }
    }

    pub fn from_db(value: &str) -> Self {
        match value {
            "list" => Self::List,
            "checklist" => Self::Checklist,
            _ => Self::Text,
        }
    }
}

impl fmt::Display for NoteType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ListStyle {
    #[default]
    Bullet,
    Numbered,
}

impl ListStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bullet => "bullet",
            Self::Numbered => "numbered",
        }
    }

    pub fn from_db(value: &str) -> Self {
        match value {
            "numbered" => Self::Numbered,
            _ => Self::Bullet,
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Bullet => Self::Numbered,
            Self::Numbered => Self::Bullet,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NoteColor {
    #[default]
    Yellow,
    Blue,
    Green,
    Pink,
    Purple,
    White,
}

impl NoteColor {
    pub const ALL: [NoteColor; 6] = [
        Self::Yellow,
        Self::Blue,
        Self::Green,
        Self::Pink,
        Self::Purple,
        Self::White,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yellow => "yellow",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Pink => "pink",
            Self::Purple => "purple",
            Self::White => "white",
        }
    }

    pub fn from_db(value: &str) -> Self {
        match value {
            "blue" => Self::Blue,
            "green" => Self::Green,
            "pink" => Self::Pink,
            "purple" => Self::Purple,
            "white" => Self::White,
            _ => Self::Yellow,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Yellow => "Yellow",
            Self::Blue => "Blue",
            Self::Green => "Green",
            Self::Pink => "Pink",
            Self::Purple => "Purple",
            Self::White => "White",
        }
    }

    pub fn css_class(self) -> &'static str {
        match self {
            Self::Yellow => "note-yellow",
            Self::Blue => "note-blue",
            Self::Green => "note-green",
            Self::Pink => "note-pink",
            Self::Purple => "note-purple",
            Self::White => "note-white",
        }
    }

    pub fn swatch_css_class(self) -> &'static str {
        match self {
            Self::Yellow => "swatch-yellow",
            Self::Blue => "swatch-blue",
            Self::Green => "swatch-green",
            Self::Pink => "swatch-pink",
            Self::Purple => "swatch-purple",
            Self::White => "swatch-white",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FormatTag {
    H1,
    H2,
    Bold,
    Italic,
    Underline,
    Link,
}

impl FormatTag {
    pub fn gtk_tag_name(self) -> &'static str {
        match self {
            Self::H1 => "h1",
            Self::H2 => "h2",
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Underline => "underline",
            Self::Link => "link",
        }
    }
}

/// Character-offset formatting span mapped directly to GTK4 TextBuffer char offsets.
/// `url` is only populated for `FormatTag::Link` and defaults to `None` for V1 backups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSpan {
    pub start: i32,
    pub end: i32,
    pub tag: FormatTag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub formatting: Vec<TextSpan>,
    pub note_type: NoteType,
    #[serde(default)]
    pub list_style: ListStyle,
    pub color: NoteColor,
    pub pos_x: Option<i32>,
    pub pos_y: Option<i32>,
    pub width: i32,
    pub height: i32,
    pub is_open: bool,
    pub is_minimized: bool,
    pub is_pinned: bool,
    pub always_on_top: bool,
    pub is_archived: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Note {
    pub fn new(note_type: NoteType, color: NoteColor) -> Self {
        let now = now_unix_secs();
        Self {
            id: Uuid::new_v4().to_string(),
            title: String::new(),
            content: String::new(),
            formatting: Vec::new(),
            note_type,
            list_style: ListStyle::Bullet,
            color,
            pos_x: None,
            pos_y: None,
            width: DEFAULT_NOTE_WIDTH,
            height: DEFAULT_NOTE_HEIGHT,
            is_open: true,
            is_minimized: false,
            is_pinned: false,
            always_on_top: false,
            is_archived: false,
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistItem {
    pub id: String,
    pub note_id: String,
    pub text: String,
    pub is_checked: bool,
    /// Current ordering index within the note.
    pub position: i32,
    /// Original creation/intended pending index so unchecking restores relative order.
    #[serde(default)]
    pub original_position: i32,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ChecklistItem {
    pub fn new(note_id: impl Into<String>, text: impl Into<String>, position: i32) -> Self {
        let now = now_unix_secs();
        Self {
            id: Uuid::new_v4().to_string(),
            note_id: note_id.into(),
            text: text.into(),
            is_checked: false,
            position,
            original_position: position,
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteWithItems {
    pub note: Note,
    #[serde(default)]
    pub items: Vec<ChecklistItem>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    pub launch_on_startup: bool,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default = "default_true")]
    pub restore_open_notes: bool,
    #[serde(default = "default_true")]
    pub show_notes_automatically: bool,
    pub default_color: NoteColor,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            launch_on_startup: false,
            start_minimized: false,
            restore_open_notes: true,
            show_notes_automatically: true,
            default_color: NoteColor::Yellow,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupBundle {
    pub schema_version: u32,
    pub exported_at: i64,
    pub settings: AppSettings,
    pub notes: Vec<NoteWithItems>,
}
