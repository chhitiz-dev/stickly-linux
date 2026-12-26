use crate::database::{Database, DbError};
use crate::models::{
    now_unix_secs, AppSettings, CalendarReminder, CalendarSchedule, ChecklistItem, ListStyle, Note,
    NoteType, NoteWithItems,
};
use crate::note_window::NoteWindow;
use crate::oauth::{
    self, AuthStatus, CalendarProvider, OAuthFlowOutcome, ProviderOAuthConfig, SecretServiceStatus,
};
use crate::settings;
use crate::workspace::WorkspaceWindow;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const AUTOSAVE_DEBOUNCE_MS: u64 = 450;

pub struct NoteManager {
    app: gtk4::Application,
    db: RefCell<Database>,
    cached_settings: RefCell<AppSettings>,
    open_windows: RefCell<HashMap<String, Rc<NoteWindow>>>,
    pending_timers: RefCell<HashMap<String, glib::SourceId>>,
    dirty_ids: RefCell<HashSet<String>>,
    workspace_ui: RefCell<Option<Rc<WorkspaceWindow>>>,
    oauth_statuses: RefCell<[AuthStatus; 2]>,
    oauth_cancels: RefCell<[Option<Arc<AtomicBool>>; 2]>,
    oauth_gens: RefCell<[u64; 2]>,
    sync_in_progress: RefCell<[bool; 2]>,
    last_sync_info: RefCell<[Option<String>; 2]>,
    secret_service_status: RefCell<Option<SecretServiceStatus>>,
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
            workspace_ui: RefCell::new(None),
            oauth_statuses: RefCell::new([AuthStatus::NotConnected, AuthStatus::NotConnected]),
            oauth_cancels: RefCell::new([None, None]),
            oauth_gens: RefCell::new([0, 0]),
            sync_in_progress: RefCell::new([false, false]),
            last_sync_info: RefCell::new([None, None]),
            secret_service_status: RefCell::new(None),
            tray_hold_guard: RefCell::new(None),
            shutting_down: Cell::new(false),
        })
    }

    pub fn oauth_status(&self, provider: CalendarProvider) -> AuthStatus {
        self.oauth_statuses.borrow()[provider.index()].clone()
    }

    pub fn set_oauth_status(&self, provider: CalendarProvider, status: AuthStatus) {
        self.oauth_statuses.borrow_mut()[provider.index()] = status;
    }

    pub fn secret_service_status(&self) -> Option<SecretServiceStatus> {
        self.secret_service_status.borrow().clone()
    }

    pub fn probe_oauth_connection<F: Fn(SecretServiceStatus, AuthStatus) + 'static>(
        self: &Rc<Self>,
        provider: CalendarProvider,
        on_update: F,
    ) {
        let (tx, rx) = async_channel::bounded::<(SecretServiceStatus, AuthStatus)>(1);
        thread::spawn(move || {
            let result = oauth::probe_provider_state(provider);
            let _ = tx.send_blocking(result);
        });
        let mgr_weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok((svc_status, probed_auth)) = rx.recv().await else {
                return;
            };
            let Some(mgr) = mgr_weak.upgrade() else {
                return;
            };
            *mgr.secret_service_status.borrow_mut() = Some(svc_status.clone());
            let current = mgr.oauth_status(provider);
            let effective = if matches!(current, AuthStatus::NotConnected) {
                if !matches!(probed_auth, AuthStatus::NotConnected) {
                    mgr.set_oauth_status(provider, probed_auth.clone());
                }
                mgr.oauth_status(provider)
            } else {
                current
            };
            on_update(svc_status, effective);
        });
    }

    pub fn start_oauth_flow<F: Fn(AuthStatus) + 'static>(
        self: &Rc<Self>,
        provider: CalendarProvider,
        config: ProviderOAuthConfig,
        on_update: F,
    ) {
        self.cancel_oauth_flow(provider);
        let flow_id = {
            let mut gens = self.oauth_gens.borrow_mut();
            gens[provider.index()] = gens[provider.index()].wrapping_add(1);
            gens[provider.index()]
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.oauth_cancels.borrow_mut()[provider.index()] = Some(Arc::clone(&cancel));
        self.set_oauth_status(provider, AuthStatus::Syncing);
        on_update(AuthStatus::Syncing);

        let (tx, rx) = async_channel::bounded::<OAuthFlowOutcome>(1);
        thread::spawn(move || {
            let outcome = oauth::run_oauth_flow(provider, config, cancel);
            let _ = tx.send_blocking(outcome);
        });

        let mgr_weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(outcome) = rx.recv().await else {
                return;
            };
            let Some(mgr) = mgr_weak.upgrade() else {
                return;
            };
            if mgr.oauth_gens.borrow()[provider.index()] != flow_id {
                return;
            }
            mgr.oauth_cancels.borrow_mut()[provider.index()] = None;
            let connected_google = matches!(outcome, OAuthFlowOutcome::Connected { .. })
                && provider == CalendarProvider::Google;
            let next = match outcome {
                OAuthFlowOutcome::Connected { account } => AuthStatus::Connected { account },
                OAuthFlowOutcome::Cancelled => AuthStatus::NotConnected,
                OAuthFlowOutcome::Failed(msg) => AuthStatus::Failed(msg),
            };
            mgr.set_oauth_status(provider, next.clone());
            on_update(next);
            if connected_google {
                mgr.sync_calendar_provider(CalendarProvider::Google, |_| {});
            }
        });
    }

    pub fn is_calendar_syncing(&self, provider: CalendarProvider) -> bool {
        self.sync_in_progress.borrow()[provider.index()]
    }

    pub fn last_sync_info(&self, provider: CalendarProvider) -> Option<String> {
        self.last_sync_info.borrow()[provider.index()].clone()
    }

    pub fn list_synced_provider_map(&self) -> HashMap<String, String> {
        self.db
            .borrow()
            .list_synced_provider_map()
            .unwrap_or_default()
    }

    /// Pulls meetings/events from the external calendar provider into local SQLite storage.
    pub fn sync_calendar_provider<F: Fn(Result<String, String>) + 'static>(
        self: &Rc<Self>,
        provider: CalendarProvider,
        on_done: F,
    ) {
        if provider != CalendarProvider::Google {
            let msg = "Outlook event sync is not yet implemented.".to_string();
            on_done(Err(msg));
            return;
        }
        if self.sync_in_progress.borrow()[provider.index()] {
            return;
        }
        let Some(config) = oauth::load_provider_config(provider) else {
            let msg = "Google OAuth config is missing.".to_string();
            self.last_sync_info.borrow_mut()[provider.index()] = Some(msg.clone());
            on_done(Err(msg));
            return;
        };

        self.sync_in_progress.borrow_mut()[provider.index()] = true;
        self.last_sync_info.borrow_mut()[provider.index()] =
            Some("Syncing Google Calendar...".to_string());

        let (tx, rx) = async_channel::bounded::<Result<Vec<oauth::SyncedExternalEvent>, String>>(1);
        thread::spawn(move || {
            let res = oauth::fetch_google_calendar_events(&config);
            let _ = tx.send_blocking(res);
        });

        let mgr_weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(fetch_res) = rx.recv().await else {
                if let Some(mgr) = mgr_weak.upgrade() {
                    mgr.sync_in_progress.borrow_mut()[provider.index()] = false;
                }
                return;
            };
            let Some(mgr) = mgr_weak.upgrade() else {
                return;
            };
            mgr.sync_in_progress.borrow_mut()[provider.index()] = false;

            let result = match fetch_res {
                Ok(events) => {
                    let total = events.len();
                    let Some(note_id) = mgr.ensure_default_calendar_note_id() else {
                        let msg = "Could not create local Calendar Note for synced events."
                            .to_string();
                        mgr.last_sync_info.borrow_mut()[provider.index()] = Some(msg.clone());
                        on_done(Err(msg));
                        return;
                    };
                    let upsert_res = mgr.db.borrow_mut().upsert_synced_events(&note_id, &events);
                    match upsert_res {
                        Ok(stats) => {
                            let summary = if total == 0 {
                                "Synced — no meetings found in primary calendar (-30d to +180d)."
                                    .to_string()
                            } else {
                                format!(
                                    "Synced {total} event(s) ({} new, {} updated, {} cancelled).",
                                    stats.added, stats.updated, stats.cancelled
                                )
                            };
                            settings::log_startup(&format!("Google Calendar: {summary}"));
                            if let Some(win) = mgr.open_windows.borrow().get(&note_id).cloned() {
                                win.reload_calendar();
                            }
                            mgr.refresh_manager_if_open();
                            Ok(summary)
                        }
                        Err(err) => {
                            let msg = format!("Failed saving synced events: {err}");
                            settings::log_startup(&msg);
                            Err(msg)
                        }
                    }
                }
                Err(err) => {
                    settings::log_startup(&format!("Google Calendar sync failed: {err}"));
                    Err(err)
                }
            };

            let info = match &result {
                Ok(msg) | Err(msg) => msg.clone(),
            };
            mgr.last_sync_info.borrow_mut()[provider.index()] = Some(info);
            on_done(result);
        });
    }

    pub fn cancel_oauth_flow(&self, provider: CalendarProvider) {
        {
            let mut gens = self.oauth_gens.borrow_mut();
            gens[provider.index()] = gens[provider.index()].wrapping_add(1);
        }
        if let Some(flag) = self.oauth_cancels.borrow_mut()[provider.index()].take() {
            flag.store(true, Ordering::Relaxed);
        }
        if matches!(self.oauth_status(provider), AuthStatus::Syncing) {
            self.set_oauth_status(provider, AuthStatus::NotConnected);
        }
    }

    pub fn disconnect_oauth(self: &Rc<Self>, provider: CalendarProvider) -> Result<(), String> {
        self.cancel_oauth_flow(provider);
        oauth::clear_refresh_token(provider)?;
        self.set_oauth_status(provider, AuthStatus::NotConnected);
        self.last_sync_info.borrow_mut()[provider.index()] = None;
        Ok(())
    }

    pub fn app(&self) -> &gtk4::Application {
        &self.app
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

        // Silently pull Google Calendar events on startup if configured and already connected.
        if oauth::load_provider_config(CalendarProvider::Google).is_some() {
            let mgr_weak = Rc::downgrade(self);
            self.probe_oauth_connection(CalendarProvider::Google, move |_, auth| {
                if matches!(auth, AuthStatus::Connected { .. }) {
                    if let Some(mgr) = mgr_weak.upgrade() {
                        mgr.sync_calendar_provider(CalendarProvider::Google, |_| {});
                    }
                }
            });
        }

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
        if let Some(ws) = self.workspace_ui.borrow().as_ref() {
            ws.window().set_visible(false);
        }
    }

    pub fn current_settings(&self) -> AppSettings {
        self.cached_settings.borrow().clone()
    }

    pub fn update_settings(self: &Rc<Self>, new_settings: AppSettings) {
        let prev = self.cached_settings.borrow().clone();
        if let Err(err) = self.db.borrow_mut().save_settings(&new_settings) {
            settings::log_startup(&format!("Failed to save settings: {err}"));
        }
        let format_changed = prev.time_format != new_settings.time_format
            || prev.date_format != new_settings.date_format;
        *self.cached_settings.borrow_mut() = new_settings;

        if format_changed {
            let windows: Vec<Rc<NoteWindow>> =
                self.open_windows.borrow().values().cloned().collect();
            for win in windows {
                win.reload_calendar();
            }
        }
        self.refresh_manager_if_open();
    }

    pub fn update_list_style(self: &Rc<Self>, note_id: &str, style: ListStyle) {
        if let Some(win) = self.open_windows.borrow().get(note_id) {
            win.set_list_style_in_memory(style);
        }
        self.mark_dirty(note_id);
    }

    pub fn list_calendar_schedules(
        &self,
        note_id: &str,
    ) -> Vec<(CalendarSchedule, Vec<CalendarReminder>)> {
        self.db
            .borrow()
            .list_calendar_schedules_for_note(note_id)
            .unwrap_or_default()
    }

    pub fn list_all_active_calendar_schedules(
        &self,
    ) -> Vec<(CalendarSchedule, Vec<CalendarReminder>)> {
        self.db
            .borrow()
            .list_all_calendar_schedules_active()
            .unwrap_or_default()
    }

    pub fn list_notes_by_type(
        &self,
        archived: bool,
        query: &str,
        note_type: NoteType,
    ) -> Vec<NoteWithItems> {
        self.db
            .borrow()
            .list_notes(archived, Some(query))
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| entry.note.note_type == note_type)
            .collect()
    }

    /// Returns the first non-archived Calendar Note ID, creating a default one if none exists.
    pub fn ensure_default_calendar_note_id(self: &Rc<Self>) -> Option<String> {
        if let Ok(notes) = self.db.borrow().list_notes(false, None) {
            if let Some(found) = notes
                .into_iter()
                .find(|e| e.note.note_type == NoteType::Calendar)
            {
                return Some(found.note.id);
            }
        }
        let default_color = self.cached_settings.borrow().default_color;
        let mut note = Note::new(NoteType::Calendar, default_color);
        note.is_open = false;
        if let Err(err) = self.db.borrow_mut().create_note(&note) {
            settings::log_startup(&format!("Failed to create default calendar note: {err}"));
            return None;
        }
        self.refresh_manager_if_open();
        Some(note.id)
    }

    pub fn save_calendar_schedule(
        self: &Rc<Self>,
        schedule: &CalendarSchedule,
        reminders: &[CalendarReminder],
    ) {
        if let Err(err) = self
            .db
            .borrow_mut()
            .save_calendar_schedule(schedule, reminders)
        {
            settings::log_startup(&format!("Failed to save calendar schedule: {err}"));
            return;
        }
        if let Some(win) = self.open_windows.borrow().get(&schedule.note_id).cloned() {
            win.reload_calendar();
        }
        self.refresh_manager_if_open();
    }

    pub fn delete_calendar_schedule(self: &Rc<Self>, note_id: &str, schedule_id: &str) {
        if let Err(err) = self.db.borrow_mut().delete_calendar_schedule(schedule_id) {
            settings::log_startup(&format!("Failed to delete calendar schedule: {err}"));
            return;
        }
        if let Some(win) = self.open_windows.borrow().get(note_id).cloned() {
            win.reload_calendar();
        }
        self.refresh_manager_if_open();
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
                if let Some(existing) = self.open_windows.borrow().get(&entry.note.id).cloned() {
                    if entry.note.note_type == NoteType::Calendar {
                        existing.reload_calendar();
                    }
                } else {
                    self.spawn_note_window(entry.note, entry.items);
                }
            }
        }
        self.refresh_manager_if_open();
        Ok(count)
    }

    pub fn open_settings_window(self: &Rc<Self>) {
        let parent = self
            .workspace_ui
            .borrow()
            .as_ref()
            .map(|ws| ws.window().clone());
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
        self.cancel_oauth_flow(CalendarProvider::Google);
        self.cancel_oauth_flow(CalendarProvider::Outlook);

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
        if let Some(ws) = self.workspace_ui.borrow().clone() {
            ws.present();
            ws.refresh();
            return;
        }
        let ws = WorkspaceWindow::new(self);
        *self.workspace_ui.borrow_mut() = Some(Rc::clone(&ws));
        ws.present();
    }

    pub fn clear_workspace_window(&self) {
        self.workspace_ui.borrow_mut().take();
    }

    pub fn refresh_manager_if_open(self: &Rc<Self>) {
        if let Some(ws) = self.workspace_ui.borrow().clone() {
            ws.refresh();
        }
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
