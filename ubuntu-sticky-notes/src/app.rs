use crate::database::Database;
use crate::models::NoteType;
use crate::note_manager::NoteManager;
use crate::settings;
use crate::tray::{TrayAction, TrayController};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

const APP_ID: &str = "io.github.stickly";

pub struct SticklyApp {
    gtk_app: gtk4::Application,
}

impl SticklyApp {
    pub fn new(is_autostart: bool) -> Self {
        let gtk_app = gtk4::Application::builder().application_id(APP_ID).build();

        let manager_slot: Rc<RefCell<Option<Rc<NoteManager>>>> = Rc::new(RefCell::new(None));
        let tray_slot: Rc<RefCell<Option<TrayController>>> = Rc::new(RefCell::new(None));

        gtk_app.connect_startup(|app| {
            Self::load_css();
            app.set_accels_for_action("app.new-text-note", &["<Primary>n"]);
            app.set_accels_for_action("app.new-list-note", &["<Primary><Shift>l"]);
            app.set_accels_for_action("app.new-checklist-note", &["<Primary><Shift>n"]);
            app.set_accels_for_action("app.new-calendar-note", &["<Primary><Shift>c"]);
            app.set_accels_for_action("app.show-manager", &["<Primary>m"]);
            app.set_accels_for_action("app.open-settings", &["<Primary>comma"]);
            app.set_accels_for_action("app.quit", &["<Primary>q"]);
        });

        let manager_for_activate = Rc::clone(&manager_slot);
        let tray_for_activate = Rc::clone(&tray_slot);
        gtk_app.connect_activate(move |app| {
            if let Some(existing) = manager_for_activate.borrow().as_ref() {
                settings::log_startup("Secondary instance activated; focusing existing Stickly");
                existing.activate_existing();
                return;
            }

            let start_instant =
                std::env::var_os("STICKLY_MEASURE_STARTUP").map(|_| std::time::Instant::now());

            let db_path = Database::default_db_path();
            let db = match Database::open_at(&db_path) {
                Ok(db) => {
                    settings::log_startup(&format!(
                        "Opened SQLite database: {}",
                        db_path.display()
                    ));
                    db
                }
                Err(err) => {
                    settings::log_startup(&format!(
                        "Fatal: unable to open SQLite database {}: {err}",
                        db_path.display()
                    ));
                    app.quit();
                    return;
                }
            };

            let manager = NoteManager::new(app.clone(), db);
            // Apply saved appearance mode and keep XDG autostart healthy if enabled in DB.
            settings::apply_theme_preference(manager.current_settings().theme_mode);
            settings::sync_autostart_if_needed(manager.current_settings().launch_on_startup);

            Self::register_actions(app, &manager);
            *manager_for_activate.borrow_mut() = Some(Rc::clone(&manager));

            // Spawn native StatusNotifierItem tray integration (event-driven, zero polling)
            let (tray_ctrl, tray_rx) = TrayController::spawn();
            *tray_for_activate.borrow_mut() = Some(tray_ctrl);
            Self::bind_tray_events(app, &manager, tray_rx);
            settings::log_startup("System tray service spawned");

            // Restore notes independently according to startup & restoration settings.
            manager.restore_on_startup(is_autostart);

            if let Some(t0) = start_instant {
                glib::idle_add_local_once(move || {
                    println!(
                        "STICKLY_STARTUP_MS={:.2}",
                        t0.elapsed().as_secs_f64() * 1000.0
                    );
                });
            }
        });

        let manager_for_shutdown = Rc::clone(&manager_slot);
        let tray_for_shutdown = Rc::clone(&tray_slot);
        gtk_app.connect_shutdown(move |_| {
            settings::log_startup("Stickly shutting down; flushing open notes");
            if let Some(manager) = manager_for_shutdown.borrow().as_ref() {
                manager.flush_all_on_shutdown();
            }
            if let Some(tray) = tray_for_shutdown.borrow_mut().take() {
                tray.shutdown();
            }
        });

        Self { gtk_app }
    }

    pub fn run_with_args(&self, args: &[String]) -> glib::ExitCode {
        self.gtk_app.run_with_args(args)
    }

    fn bind_tray_events(
        app: &gtk4::Application,
        manager: &Rc<NoteManager>,
        rx: async_channel::Receiver<TrayAction>,
    ) {
        let app_clone = app.clone();
        let mgr_weak = Rc::downgrade(manager);
        glib::spawn_future_local(async move {
            while let Ok(action) = rx.recv().await {
                let Some(mgr) = mgr_weak.upgrade() else {
                    break;
                };
                match action {
                    TrayAction::NewTextNote => mgr.create_note(NoteType::Text),
                    TrayAction::NewListNote => mgr.create_note(NoteType::List),
                    TrayAction::NewChecklistNote => mgr.create_note(NoteType::Checklist),
                    TrayAction::NewCalendarNote => mgr.create_note(NoteType::Calendar),
                    TrayAction::ShowAllNotes => mgr.show_all_notes(),
                    TrayAction::HideAllNotes => mgr.hide_all_notes(),
                    TrayAction::OpenManager => mgr.show_manager_window(),
                    TrayAction::OpenSettings => mgr.open_settings_window(),
                    TrayAction::Quit => {
                        mgr.flush_all_on_shutdown();
                        app_clone.quit();
                        break;
                    }
                }
            }
        });
    }

    fn register_actions(app: &gtk4::Application, manager: &Rc<NoteManager>) {
        let new_text = gio::SimpleAction::new("new-text-note", None);
        let mgr_weak = Rc::downgrade(manager);
        new_text.connect_activate(move |_, _| {
            if let Some(mgr) = mgr_weak.upgrade() {
                mgr.create_note(NoteType::Text);
            }
        });
        app.add_action(&new_text);

        let new_list = gio::SimpleAction::new("new-list-note", None);
        let mgr_weak = Rc::downgrade(manager);
        new_list.connect_activate(move |_, _| {
            if let Some(mgr) = mgr_weak.upgrade() {
                mgr.create_note(NoteType::List);
            }
        });
        app.add_action(&new_list);

        let new_checklist = gio::SimpleAction::new("new-checklist-note", None);
        let mgr_weak = Rc::downgrade(manager);
        new_checklist.connect_activate(move |_, _| {
            if let Some(mgr) = mgr_weak.upgrade() {
                mgr.create_note(NoteType::Checklist);
            }
        });
        app.add_action(&new_checklist);

        let new_calendar = gio::SimpleAction::new("new-calendar-note", None);
        let mgr_weak = Rc::downgrade(manager);
        new_calendar.connect_activate(move |_, _| {
            if let Some(mgr) = mgr_weak.upgrade() {
                mgr.create_note(NoteType::Calendar);
            }
        });
        app.add_action(&new_calendar);

        let show_manager = gio::SimpleAction::new("show-manager", None);
        let mgr_weak = Rc::downgrade(manager);
        show_manager.connect_activate(move |_, _| {
            if let Some(mgr) = mgr_weak.upgrade() {
                mgr.show_manager_window();
            }
        });
        app.add_action(&show_manager);

        let open_settings = gio::SimpleAction::new("open-settings", None);
        let mgr_weak = Rc::downgrade(manager);
        open_settings.connect_activate(move |_, _| {
            if let Some(mgr) = mgr_weak.upgrade() {
                mgr.open_settings_window();
            }
        });
        app.add_action(&open_settings);

        let quit_action = gio::SimpleAction::new("quit", None);
        let app_clone = app.clone();
        let mgr_weak = Rc::downgrade(manager);
        quit_action.connect_activate(move |_, _| {
            if let Some(mgr) = mgr_weak.upgrade() {
                mgr.flush_all_on_shutdown();
            }
            app_clone.quit();
        });
        app.add_action(&quit_action);
    }

    fn load_css() {
        let provider = gtk4::CssProvider::new();
        #[allow(deprecated)]
        provider.load_from_data(include_str!("../assets/style.css"));

        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    }
}
