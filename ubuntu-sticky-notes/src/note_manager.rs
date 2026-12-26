use crate::database::{Database, DbError};
use crate::models::{
    now_unix_secs, AppSettings, ChecklistItem, ListStyle, Note, NoteType, NoteWithItems,
};
use crate::note_window::NoteWindow;
use crate::settings;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

const AUTOSAVE_DEBOUNCE_MS: u64 = 450;

struct ManagerWindowUi {
    window: gtk4::ApplicationWindow,
    search_entry: gtk4::SearchEntry,
    filter_dropdown: gtk4::DropDown,
    stack: gtk4::Stack,
    flow_box: gtk4::FlowBox,
}

pub struct NoteManager {
    app: gtk4::Application,
    db: RefCell<Database>,
    cached_settings: RefCell<AppSettings>,
    open_windows: RefCell<HashMap<String, Rc<NoteWindow>>>,
    pending_timers: RefCell<HashMap<String, glib::SourceId>>,
    dirty_ids: RefCell<HashSet<String>>,
    manager_ui: RefCell<Option<ManagerWindowUi>>,
    tray_hold_guard: RefCell<Option<gio::ApplicationHoldGuard>>,
    shutting_down: Cell<bool>,
}

impl NoteManager {
    pub fn new(app: gtk4::Application, db: Database) -> Rc<Self> {
        let initial_settings = db.load_settings().unwrap_or_default();
        Rc::new(Self {
            app,
            db: RefCell::new(db),
            cached_settings: RefCell::new(initial_settings),
            open_windows: RefCell::new(HashMap::new()),
            pending_timers: RefCell::new(HashMap::new()),
            dirty_ids: RefCell::new(HashSet::new()),
            manager_ui: RefCell::new(None),
            tray_hold_guard: RefCell::new(None),
            shutting_down: Cell::new(false),
        })
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.get()
    }

    /// Called once on initial application launch to restore open notes according to startup settings.
    /// Runs independently from XDG autostart registration.
    pub fn restore_on_startup(self: &Rc<Self>, is_autostart: bool) {
        let st = self.cached_settings.borrow().clone();
        settings::log_startup(&format!(
            "Restoring startup state (autostart={is_autostart}, \
             restore_open_notes={}, show_notes_automatically={}, start_minimized={})",
            st.restore_open_notes, st.show_notes_automatically, st.start_minimized
        ));

        // Keep an application hold guard so hiding/closing notes leaves Stickly in the tray.
        self.ensure_tray_hold();

        if is_autostart {
            if st.show_notes_automatically && st.restore_open_notes {
                match self.db.borrow().list_open_notes() {
                    Ok(open_notes) if !open_notes.is_empty() => {
                        settings::log_startup(&format!(
                            "Autostart restoring {} open note(s) (start_minimized={})",
                            open_notes.len(),
                            st.start_minimized
                        ));
                        for entry in open_notes {
                            self.spawn_note_window_with_options(
                                entry.note,
                                entry.items,
                                st.start_minimized,
                            );
                        }
                    }
                    Ok(_) => {
                        settings::log_startup("Autostart complete: no previously open notes");
                    }
                    Err(err) => {
                        settings::log_startup(&format!(
                            "Autostart error loading open notes: {err}"
                        ));
                    }
                }
            } else {
                settings::log_startup("Autostart staying hidden in system tray per settings");
            }
            return;
        }

        // Manual launch from Ubuntu Application Menu or terminal
        if st.restore_open_notes {
            match self.db.borrow().list_open_notes() {
                Ok(open_notes) if !open_notes.is_empty() => {
                    if st.show_notes_automatically {
                        settings::log_startup(&format!(
                            "Manual launch restoring {} open note(s) (start_minimized={})",
                            open_notes.len(),
                            st.start_minimized
                        ));
                        for entry in open_notes {
                            self.spawn_note_window_with_options(
                                entry.note,
                                entry.items,
                                st.start_minimized,
                            );
                        }
                    } else {
                        self.show_manager_window();
                    }
                    return;
                }
                Ok(_) => {}
                Err(err) => {
                    settings::log_startup(&format!("Error loading open notes: {err}"));
                }
            }
        }

        let has_any = self.db.borrow().has_any_notes().unwrap_or(false);
        if !has_any {
            self.create_note(NoteType::Text);
        } else {
            self.show_manager_window();
        }
    }

    /// Called on secondary single-instance activation (e.g., clicking app icon while running).
    pub fn activate_existing(self: &Rc<Self>) {
        self.show_all_notes();
    }

    pub fn show_all_notes(self: &Rc<Self>) {
        let windows: Vec<Rc<NoteWindow>> = self.open_windows.borrow().values().cloned().collect();
        if windows.is_empty() {
            if self.cached_settings.borrow().restore_open_notes {
                if let Ok(open_notes) = self.db.borrow().list_open_notes() {
                    if !open_notes.is_empty() {
                        for entry in open_notes {
                            self.spawn_note_window(entry.note, entry.items);
                        }
                        return;
                    }
                }
            }
            self.show_manager_window();
            return;
        }
        for win in windows {
            win.window().set_visible(true);
            win.restore_from_minimized();
        }
    }

    pub fn hide_all_notes(&self) {
        self.ensure_tray_hold();
        for win in self.open_windows.borrow().values() {
            win.window().set_visible(false);
        }
        if let Some(ui) = self.manager_ui.borrow().as_ref() {
            ui.window.set_visible(false);
        }
    }

    pub fn current_settings(&self) -> AppSettings {
        self.cached_settings.borrow().clone()
    }

    pub fn update_settings(&self, new_settings: AppSettings) {
        if let Err(err) = self.db.borrow_mut().save_settings(&new_settings) {
            settings::log_startup(&format!("Failed to save settings: {err}"));
        }
        *self.cached_settings.borrow_mut() = new_settings;
    }

    pub fn update_list_style(self: &Rc<Self>, note_id: &str, style: ListStyle) {
        if let Some(win) = self.open_windows.borrow().get(note_id) {
            win.set_list_style_in_memory(style);
        }
        self.mark_dirty(note_id);
    }

    pub fn export_backup(&self, path: &Path) -> Result<(), DbError> {
        self.db.borrow().export_backup(path)
    }

    pub fn import_backup(self: &Rc<Self>, path: &Path) -> Result<usize, DbError> {
        let count = self.db.borrow_mut().import_backup(path)?;
        let refreshed_settings = self.db.borrow().load_settings().unwrap_or_default();
        *self.cached_settings.borrow_mut() = refreshed_settings;

        if let Ok(open_notes) = self.db.borrow().list_open_notes() {
            for entry in open_notes {
                if !self.open_windows.borrow().contains_key(&entry.note.id) {
                    self.spawn_note_window(entry.note, entry.items);
                }
            }
        }
        self.refresh_manager_if_open();
        Ok(count)
    }

    pub fn open_settings_window(self: &Rc<Self>) {
        let parent = self
            .manager_ui
            .borrow()
            .as_ref()
            .map(|ui| ui.window.clone());
        settings::show_settings_window(&self.app, parent.as_ref(), self);
    }

    pub fn create_note(self: &Rc<Self>, note_type: NoteType) {
        let default_color = self.cached_settings.borrow().default_color;

        let note = Note::new(note_type, default_color);
        if let Err(err) = self.db.borrow_mut().create_note(&note) {
            settings::log_startup(&format!("Failed to create note in SQLite: {err}"));
            return;
        }

        self.spawn_note_window(note, Vec::new());
        self.refresh_manager_if_open();
    }

    /// Converts an open note between Text, List, and Checklist without losing content.
    pub fn convert_note_type(self: &Rc<Self>, note_id: &str, target: NoteType) {
        self.cancel_timer(note_id);
        self.dirty_ids.borrow_mut().remove(note_id);

        let win_opt = self.open_windows.borrow_mut().remove(note_id);
        let Some(old_win) = win_opt else {
            return;
        };

        let (mut note, existing_items) = old_win.snapshot_note();
        if note.note_type == target {
            self.open_windows
                .borrow_mut()
                .insert(note_id.to_string(), old_win);
            return;
        }

        let new_items: Vec<ChecklistItem> = match (note.note_type, target) {
            (NoteType::Text, NoteType::List | NoteType::Checklist) => {
                let converted = note
                    .content
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .enumerate()
                    .map(|(idx, line)| ChecklistItem::new(&note.id, line.trim(), idx as i32))
                    .collect();
                note.content.clear();
                note.formatting.clear();
                converted
            }
            (NoteType::List, NoteType::Checklist) => existing_items.unwrap_or_default(),
            (NoteType::Checklist, NoteType::List) => existing_items
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .map(|(idx, mut item)| {
                    item.is_checked = false;
                    item.position = idx as i32;
                    item.original_position = idx as i32;
                    item.updated_at = now_unix_secs();
                    item
                })
                .collect(),
            (NoteType::List | NoteType::Checklist, NoteType::Text) => {
                let mut items = existing_items.unwrap_or_default();
                items
                    .sort_by_key(|i| (i.is_checked, i.position, i.original_position, i.created_at));
                let lines: Vec<String> = items
                    .into_iter()
                    .map(|item| {
                        if item.is_checked {
                            format!("[x] {}", item.text)
                        } else {
                            item.text
                        }
                    })
                    .collect();
                note.content = lines.join("\n");
                note.formatting.clear();
                Vec::new()
            }
            _ => Vec::new(),
        };

        note.note_type = target;
        note.updated_at = now_unix_secs();
        self.persist_immediately(&note, Some(&new_items));

        old_win.window().destroy();
        self.spawn_note_window(note, new_items);
        self.refresh_manager_if_open();
    }

    pub fn open_or_focus_note(self: &Rc<Self>, note_id: &str) {
        if let Some(existing) = self.open_windows.borrow().get(note_id).cloned() {
            existing.restore_from_minimized();
            return;
        }

        let loaded = match self.db.borrow().get_note_with_items(note_id) {
            Ok(Some(entry)) => entry,
            Ok(None) => return,
            Err(err) => {
                settings::log_startup(&format!("Failed to load note {note_id}: {err}"));
                return;
            }
        };

        let mut note = loaded.note;
        note.is_open = true;
        note.is_minimized = false;
        note.is_archived = false;
        note.updated_at = now_unix_secs();

        if let Err(err) = self.db.borrow_mut().save_note(&note) {
            settings::log_startup(&format!("Failed to mark note open: {err}"));
        }

        self.spawn_note_window(note, loaded.items);
        self.refresh_manager_if_open();
    }

    /// Marks a note dirty and schedules a single debounced snapshot + SQLite write.
    pub fn mark_dirty(self: &Rc<Self>, note_id: &str) {
        self.dirty_ids.borrow_mut().insert(note_id.to_string());

        if let Some(old_timer) = self.pending_timers.borrow_mut().remove(note_id) {
            old_timer.remove();
        }

        let weak_mgr = Rc::downgrade(self);
        let id_for_timer = note_id.to_string();
        let source_id =
            glib::timeout_add_local_once(Duration::from_millis(AUTOSAVE_DEBOUNCE_MS), move || {
                if let Some(mgr) = weak_mgr.upgrade() {
                    mgr.pending_timers.borrow_mut().remove(&id_for_timer);
                    mgr.flush_note(&id_for_timer);
                }
            });

        self.pending_timers
            .borrow_mut()
            .insert(note_id.to_string(), source_id);
    }

    /// Closes the floating note window without deleting it; Stickly stays running in the tray.
    pub fn hide_note(self: &Rc<Self>, note_id: &str) {
        self.cancel_timer(note_id);
        self.dirty_ids.borrow_mut().remove(note_id);
        let window_opt = self.open_windows.borrow_mut().remove(note_id);

        if let Some(win) = window_opt {
            let (mut note, items) = win.snapshot_note();
            note.is_open = false;
            note.is_minimized = false;
            note.updated_at = now_unix_secs();
            self.persist_immediately(&note, items.as_deref());
            win.window().destroy();
        } else if let Ok(Some(mut loaded)) = self.db.borrow().get_note_with_items(note_id) {
            loaded.note.is_open = false;
            let _ = self.db.borrow_mut().save_note(&loaded.note);
        }

        self.ensure_tray_hold();
        self.refresh_manager_if_open();
    }

    pub fn set_archived(self: &Rc<Self>, note_id: &str, archived: bool) {
        self.cancel_timer(note_id);
        self.dirty_ids.borrow_mut().remove(note_id);
        let window_opt = if archived {
            self.open_windows.borrow_mut().remove(note_id)
        } else {
            None
        };

        if let Some(win) = window_opt {
            let (mut note, items) = win.snapshot_note();
            note.is_archived = true;
            note.is_open = false;
            note.is_minimized = false;
            note.updated_at = now_unix_secs();
            self.persist_immediately(&note, items.as_deref());
            win.window().destroy();
        } else if let Ok(Some(mut loaded)) = self.db.borrow().get_note_with_items(note_id) {
            loaded.note.is_archived = archived;
            if archived {
                loaded.note.is_open = false;
            }
            loaded.note.updated_at = now_unix_secs();
            let _ = self.db.borrow_mut().save_note(&loaded.note);
        }

        self.ensure_tray_hold();
        self.refresh_manager_if_open();
    }

    pub fn delete_note(self: &Rc<Self>, note_id: &str) {
        self.cancel_timer(note_id);
        self.dirty_ids.borrow_mut().remove(note_id);

        if let Some(win) = self.open_windows.borrow_mut().remove(note_id) {
            win.window().destroy();
        }

        if let Err(err) = self.db.borrow_mut().delete_note(note_id) {
            settings::log_startup(&format!("Failed to delete note {note_id}: {err}"));
        }

        self.ensure_tray_hold();
        self.refresh_manager_if_open();
    }

    fn ensure_tray_hold(&self) {
        if !self.is_shutting_down() && self.tray_hold_guard.borrow().is_none() {
            *self.tray_hold_guard.borrow_mut() = Some(self.app.hold());
        }
    }

    /// Flushes all open windows in a single SQLite transaction on application shutdown.
    /// Keeps `is_open = true` for currently open windows so they restore on next launch.
    pub fn flush_all_on_shutdown(&self) {
        self.shutting_down.set(true);

        let timers: Vec<glib::SourceId> = self
            .pending_timers
            .borrow_mut()
            .drain()
            .map(|(_, id)| id)
            .collect();
        for timer in timers {
            timer.remove();
        }
        self.dirty_ids.borrow_mut().clear();

        let windows: Vec<Rc<NoteWindow>> = self.open_windows.borrow().values().cloned().collect();
        let mut batch = Vec::with_capacity(windows.len());
        for win in windows {
            let (mut note, items) = win.snapshot_note();
            note.is_open = true;
            batch.push((note, items));
        }

        if let Err(err) = self.db.borrow_mut().save_notes_batch(&batch) {
            settings::log_startup(&format!("Failed to flush open notes on shutdown: {err}"));
        }
        self.tray_hold_guard.borrow_mut().take();
    }

    pub fn show_manager_window(self: &Rc<Self>) {
        self.ensure_tray_hold();
        if let Some(ui) = self.manager_ui.borrow().as_ref() {
            ui.window.set_visible(true);
            ui.window.present();
            self.refresh_manager_if_open();
            return;
        }

        let window = gtk4::ApplicationWindow::builder()
            .application(&self.app)
            .title("Stickly")
            .default_width(700)
            .default_height(510)
            .build();
        window.set_size_request(440, 340);

        let header = gtk4::HeaderBar::new();
        let search_entry = gtk4::SearchEntry::builder()
            .placeholder_text("Search notes...")
            .hexpand(true)
            .build();
        header.set_title_widget(Some(&search_entry));

        let settings_btn = gtk4::Button::builder()
            .icon_name("emblem-system-symbolic")
            .tooltip_text("Settings & Backup")
            .build();
        let filter_dropdown = gtk4::DropDown::from_strings(&["Active", "Archived"]);
        header.pack_end(&settings_btn);
        header.pack_end(&filter_dropdown);
        window.set_titlebar(Some(&header));

        let weak_mgr = Rc::downgrade(self);
        settings_btn.connect_clicked(move |_| {
            if let Some(mgr) = weak_mgr.upgrade() {
                mgr.open_settings_window();
            }
        });

        let root_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_top(14)
            .margin_bottom(14)
            .margin_start(14)
            .margin_end(14)
            .build();

        // Compact 3-type creation bar
        let quick_bar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();

        let new_text_btn = build_create_button(
            "document-edit-symbolic",
            "Text Note",
            "New Text Note (Ctrl+N)",
            true,
        );
        let new_list_btn = build_create_button(
            "view-list-symbolic",
            "List Note",
            "New List Note (Ctrl+Shift+L)",
            false,
        );
        let new_checklist_btn = build_create_button(
            "checkbox-checked-symbolic",
            "Checklist",
            "New Checklist Note (Ctrl+Shift+N)",
            false,
        );

        quick_bar.append(&new_text_btn);
        quick_bar.append(&new_list_btn);
        quick_bar.append(&new_checklist_btn);

        let stack = gtk4::Stack::new();
        stack.set_transition_type(gtk4::StackTransitionType::None);
        stack.set_vexpand(true);

        let empty_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .valign(gtk4::Align::Center)
            .halign(gtk4::Align::Center)
            .build();
        let empty_label = gtk4::Label::new(Some("No notes here yet"));
        empty_label.set_opacity(0.65);
        empty_box.append(&empty_label);

        let flow_box = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .max_children_per_line(4)
            .row_spacing(12)
            .column_spacing(12)
            .valign(gtk4::Align::Start)
            .build();

        let scrolled = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&flow_box)
            .build();

        stack.add_named(&empty_box, Some("empty"));
        stack.add_named(&scrolled, Some("grid"));

        root_box.append(&quick_bar);
        root_box.append(&stack);
        window.set_child(Some(&root_box));

        let weak_mgr = Rc::downgrade(self);
        new_text_btn.connect_clicked(move |_| {
            if let Some(mgr) = weak_mgr.upgrade() {
                mgr.create_note(NoteType::Text);
            }
        });

        let weak_mgr = Rc::downgrade(self);
        new_list_btn.connect_clicked(move |_| {
            if let Some(mgr) = weak_mgr.upgrade() {
                mgr.create_note(NoteType::List);
            }
        });

        let weak_mgr = Rc::downgrade(self);
        new_checklist_btn.connect_clicked(move |_| {
            if let Some(mgr) = weak_mgr.upgrade() {
                mgr.create_note(NoteType::Checklist);
            }
        });

        let weak_mgr = Rc::downgrade(self);
        search_entry.connect_search_changed(move |_| {
            if let Some(mgr) = weak_mgr.upgrade() {
                mgr.refresh_manager_if_open();
            }
        });

        let weak_mgr = Rc::downgrade(self);
        filter_dropdown.connect_selected_notify(move |_| {
            if let Some(mgr) = weak_mgr.upgrade() {
                mgr.refresh_manager_if_open();
            }
        });

        let weak_mgr = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(mgr) = weak_mgr.upgrade() {
                if let Some(ui) = mgr.manager_ui.borrow_mut().take() {
                    while let Some(child) = ui.flow_box.first_child() {
                        ui.flow_box.remove(&child);
                    }
                }
            }
            glib::Propagation::Proceed
        });

        *self.manager_ui.borrow_mut() = Some(ManagerWindowUi {
            window: window.clone(),
            search_entry,
            filter_dropdown,
            stack,
            flow_box,
        });

        self.refresh_manager_if_open();
        window.present();
    }

    pub fn refresh_manager_if_open(self: &Rc<Self>) {
        let (archived, query, flow_box, stack, parent_win) = {
            let guard = self.manager_ui.borrow();
            let Some(ui) = guard.as_ref() else {
                return;
            };
            (
                ui.filter_dropdown.selected() == 1,
                ui.search_entry.text().to_string(),
                ui.flow_box.clone(),
                ui.stack.clone(),
                ui.window.clone(),
            )
        };

        while let Some(child) = flow_box.first_child() {
            flow_box.remove(&child);
        }

        let notes = self
            .db
            .borrow()
            .list_notes(archived, Some(&query))
            .unwrap_or_default();

        if notes.is_empty() {
            stack.set_visible_child_name("empty");
            return;
        }

        stack.set_visible_child_name("grid");
        for entry in notes {
            let card = self.build_manager_card(&entry, &parent_win);
            flow_box.insert(&card, -1);
        }
    }

    fn build_manager_card(
        self: &Rc<Self>,
        entry: &NoteWithItems,
        parent_win: &gtk4::ApplicationWindow,
    ) -> gtk4::Box {
        let note = &entry.note;
        let card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .build();
        card.add_css_class("note-card");
        card.add_css_class(note.color.css_class());

        let header = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .build();

        if note.is_pinned {
            let pin = gtk4::Image::from_icon_name("view-pin-symbolic");
            pin.set_opacity(0.65);
            header.append(&pin);
        }

        let title_text = if note.title.trim().is_empty() {
            match note.note_type {
                NoteType::Text => "Untitled note",
                NoteType::List => "List note",
                NoteType::Checklist => "Checklist",
            }
        } else {
            note.title.as_str()
        };

        let title_label = gtk4::Label::builder()
            .label(title_text)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        title_label.add_css_class("note-card-title");

        let card_menu_btn = gtk4::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .has_frame(false)
            .build();
        card_menu_btn.add_css_class("sticky-icon-btn");

        let pop = gtk4::Popover::new();
        let pop_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();

        let open_btn = gtk4::Button::with_label(if note.is_archived {
            "Restore & Open"
        } else {
            "Open Note"
        });
        open_btn.set_has_frame(false);
        pop_box.append(&open_btn);

        let arch_btn = gtk4::Button::with_label(if note.is_archived {
            "Unarchive"
        } else {
            "Archive"
        });
        arch_btn.set_has_frame(false);
        pop_box.append(&arch_btn);

        let del_btn = gtk4::Button::with_label("Delete...");
        del_btn.set_has_frame(false);
        del_btn.add_css_class("destructive-action");
        pop_box.append(&del_btn);

        pop.set_child(Some(&pop_box));
        card_menu_btn.set_popover(Some(&pop));

        header.append(&title_label);
        header.append(&card_menu_btn);

        let preview_text = match note.note_type {
            NoteType::Text => note.content.lines().take(4).collect::<Vec<_>>().join("\n"),
            NoteType::List => entry
                .items
                .iter()
                .take(4)
                .enumerate()
                .map(|(idx, i)| match note.list_style {
                    ListStyle::Bullet => format!("• {}", i.text),
                    ListStyle::Numbered => format!("{}. {}", idx + 1, i.text),
                })
                .collect::<Vec<_>>()
                .join("\n"),
            NoteType::Checklist => entry
                .items
                .iter()
                .take(4)
                .map(|i| {
                    let mark = if i.is_checked { "✓" } else { "☐" };
                    format!("{mark} {}", i.text)
                })
                .collect::<Vec<_>>()
                .join("\n"),
        };

        let preview_label = gtk4::Label::builder()
            .label(if preview_text.is_empty() {
                "Empty note"
            } else {
                &preview_text
            })
            .xalign(0.0)
            .yalign(0.0)
            .wrap(true)
            .lines(4)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        preview_label.add_css_class("note-card-preview");

        let type_label = gtk4::Label::builder()
            .label(note.note_type.display_name())
            .xalign(0.0)
            .build();
        type_label.add_css_class("note-card-type");

        card.append(&header);
        card.append(&preview_label);
        card.append(&type_label);

        // Clicking card body opens/focuses the floating sticky note
        let click = gtk4::GestureClick::new();
        let weak_mgr = Rc::downgrade(self);
        let note_id = note.id.clone();
        click.connect_released(move |_, _, _, _| {
            if let Some(mgr) = weak_mgr.upgrade() {
                mgr.open_or_focus_note(&note_id);
            }
        });
        preview_label.add_controller(click);

        let weak_mgr = Rc::downgrade(self);
        let note_id = note.id.clone();
        let p = pop.clone();
        open_btn.connect_clicked(move |_| {
            p.popdown();
            if let Some(mgr) = weak_mgr.upgrade() {
                mgr.open_or_focus_note(&note_id);
            }
        });

        let weak_mgr = Rc::downgrade(self);
        let note_id = note.id.clone();
        let target_archived = !note.is_archived;
        let p = pop.clone();
        arch_btn.connect_clicked(move |_| {
            p.popdown();
            if let Some(mgr) = weak_mgr.upgrade() {
                mgr.set_archived(&note_id, target_archived);
            }
        });

        let weak_mgr = Rc::downgrade(self);
        let note_id = note.id.clone();
        let p = pop;
        let parent = parent_win.clone();
        del_btn.connect_clicked(move |_| {
            p.popdown();
            let dialog = gtk4::AlertDialog::builder()
                .message("Delete this note?")
                .detail("This permanently removes the note from local storage.")
                .buttons(["Cancel", "Delete"])
                .cancel_button(0)
                .default_button(0)
                .modal(true)
                .build();
            let mgr_weak = weak_mgr.clone();
            let id = note_id.clone();
            dialog.choose(Some(&parent), None::<&gio::Cancellable>, move |res| {
                if matches!(res, Ok(1)) {
                    if let Some(mgr) = mgr_weak.upgrade() {
                        mgr.delete_note(&id);
                    }
                }
            });
        });

        card
    }

    fn spawn_note_window(self: &Rc<Self>, note: Note, items: Vec<ChecklistItem>) {
        self.spawn_note_window_with_options(note, items, false);
    }

    fn spawn_note_window_with_options(
        self: &Rc<Self>,
        note: Note,
        items: Vec<ChecklistItem>,
        force_minimized: bool,
    ) {
        let id = note.id.clone();
        let win = NoteWindow::new(&self.app, note, items, Rc::downgrade(self));
        self.open_windows.borrow_mut().insert(id, Rc::clone(&win));
        win.present_and_restore_with_options(force_minimized);
    }

    fn cancel_timer(&self, note_id: &str) {
        if let Some(timer) = self.pending_timers.borrow_mut().remove(note_id) {
            timer.remove();
        }
    }

    fn flush_note(self: &Rc<Self>, note_id: &str) {
        if !self.dirty_ids.borrow_mut().remove(note_id) {
            return;
        }
        let win_opt = self.open_windows.borrow().get(note_id).cloned();
        if let Some(win) = win_opt {
            let (note, items) = win.snapshot_note();
            self.persist_immediately(&note, items.as_deref());
            self.refresh_manager_if_open();
        }
    }

    fn persist_immediately(&self, note: &Note, items: Option<&[ChecklistItem]>) {
        if let Err(err) = self.db.borrow_mut().save_note_with_items(note, items) {
            settings::log_startup(&format!("Failed to save note {}: {err}", note.id));
        }
    }
}

fn build_create_button(icon_name: &str, label: &str, tooltip: &str, expand: bool) -> gtk4::Button {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk4::Align::Center)
        .build();
    row.append(&gtk4::Image::from_icon_name(icon_name));
    row.append(&gtk4::Label::new(Some(label)));
    let btn = gtk4::Button::builder()
        .child(&row)
        .tooltip_text(tooltip)
        .hexpand(expand)
        .build();
    btn.add_css_class("quick-create-btn");
    btn
}
