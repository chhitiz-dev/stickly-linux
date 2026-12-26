use crate::models::{now_unix_secs, AppSettings, DateFormat, NoteColor, ThemeMode, TimeFormat};
use crate::note_manager::NoteManager;
use crate::oauth::{self, AuthStatus, CalendarProvider, SecretServiceStatus};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

const AUTOSTART_FILE_NAME: &str = "io.github.stickly.desktop";
const MAX_STARTUP_LOG_BYTES: u64 = 128 * 1024;

pub fn autostart_desktop_path() -> PathBuf {
    glib::user_config_dir()
        .join("autostart")
        .join(AUTOSTART_FILE_NAME)
}

pub fn startup_log_path() -> PathBuf {
    glib::user_data_dir().join("stickly").join("startup.log")
}

/// Appends a lightweight timestamped diagnostic line to `~/.local/share/stickly/startup.log`
/// and prints to stderr. Rotates by truncating once the file exceeds 128 KB.
pub fn log_startup(message: &str) {
    let ts = now_unix_secs();
    let line = format!("[{ts}] {message}\n");
    eprint!("{line}");

    let path = startup_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let truncate = fs::metadata(&path)
        .map(|m| m.len() > MAX_STARTUP_LOG_BYTES)
        .unwrap_or(false);
    let file_res = OpenOptions::new()
        .create(true)
        .write(true)
        .append(!truncate)
        .truncate(truncate)
        .open(&path);
    if let Ok(mut file) = file_res {
        let _ = file.write_all(line.as_bytes());
    }
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

fn quote_exec_arg(path: &str) -> String {
    if path.contains(' ') || path.contains('\t') {
        let escaped = path.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        path.to_string()
    }
}

/// Resolves the executable path and Exec command line for `~/.config/autostart/io.github.stickly.desktop`.
/// Passes `--autostart` so login launches honor startup settings independently of note restoration.
fn resolve_autostart_binary() -> (String, String) {
    if let Ok(appimage_path) = std::env::var("APPIMAGE") {
        let trimmed = appimage_path.trim();
        if !trimmed.is_empty() && is_executable_file(Path::new(trimmed)) {
            return (
                trimmed.to_string(),
                format!("{} --autostart", quote_exec_arg(trimmed)),
            );
        }
    }

    let system_deb_bin = Path::new("/usr/bin/stickly");
    if is_executable_file(system_deb_bin) {
        let bin = system_deb_bin.to_string_lossy().to_string();
        return (bin.clone(), format!("{bin} --autostart"));
    }

    if let Ok(exe) = std::env::current_exe() {
        let raw = exe.to_string_lossy();
        let cleaned = raw.strip_suffix(" (deleted)").unwrap_or(&raw).trim();
        if !cleaned.is_empty() && is_executable_file(Path::new(cleaned)) {
            return (
                cleaned.to_string(),
                format!("{} --autostart", quote_exec_arg(cleaned)),
            );
        }
    }

    ("stickly".to_string(), "stickly --autostart".to_string())
}

pub fn is_autostart_enabled() -> bool {
    let path = autostart_desktop_path();
    let Ok(contents) = fs::read_to_string(&path) else {
        return false;
    };
    let hidden = contents
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("Hidden=true"));
    let explicitly_disabled = contents.lines().any(|line| {
        line.trim()
            .eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    });
    !hidden && !explicitly_disabled
}

/// Ensures an enabled autostart `.desktop` entry actually exists, is unhidden, and points
/// to a valid executable (repairs stale entries after `.deb` or AppImage upgrades).
pub fn sync_autostart_if_needed(enabled_in_db: bool) {
    if !enabled_in_db {
        return;
    }
    let path = autostart_desktop_path();
    let (try_exec, expected_exec) = resolve_autostart_binary();
    let needs_write = match fs::read_to_string(&path) {
        Ok(contents) => {
            let has_exec = contents
                .lines()
                .any(|line| line.trim() == format!("Exec={expected_exec}"));
            let has_enabled = contents
                .lines()
                .any(|line| line.trim() == "X-GNOME-Autostart-enabled=true");
            let is_hidden = contents
                .lines()
                .any(|line| line.trim().eq_ignore_ascii_case("Hidden=true"));
            !has_exec || !has_enabled || is_hidden
        }
        Err(_) => true,
    };

    if needs_write {
        match set_autostart_enabled(true) {
            Ok(()) => log_startup(&format!(
                "Repaired/created XDG autostart entry at {} -> {try_exec}",
                path.display()
            )),
            Err(err) => log_startup(&format!(
                "Warning: failed to repair XDG autostart entry at {}: {err}",
                path.display()
            )),
        }
    }
}

pub fn set_autostart_enabled(enabled: bool) -> std::io::Result<()> {
    let path = autostart_desktop_path();
    if !enabled {
        if path.exists() {
            fs::remove_file(&path)?;
            log_startup(&format!("Removed XDG autostart entry: {}", path.display()));
        }
        return Ok(());
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let (try_exec, exec_cmd) = resolve_autostart_binary();
    let contents = format!(
        "[Desktop Entry]\n\
         Version=1.0\n\
         Type=Application\n\
         Name=Stickly\n\
         GenericName=Sticky Notes\n\
         Comment=Lightweight native sticky notes for Ubuntu\n\
         Exec={exec_cmd}\n\
         TryExec={try_exec}\n\
         Icon=io.github.stickly\n\
         Terminal=false\n\
         Categories=Utility;Office;\n\
         StartupWMClass=io.github.stickly\n\
         Hidden=false\n\
         NoDisplay=false\n\
         X-GNOME-Autostart-enabled=true\n\
         X-GNOME-Autostart-Delay=2\n\
         OnlyShowIn=GNOME;Unity;XFCE;LXDE;MATE;Cinnamon;KDE;\n"
    );
    fs::write(&path, contents)?;
    log_startup(&format!(
        "Wrote XDG autostart entry: {} (Exec={exec_cmd})",
        path.display()
    ));
    Ok(())
}

/// Applies Light, Dark, or System preference cleanly via GTK4 application settings.
pub fn apply_theme_preference(mode: ThemeMode) {
    if let Some(gtk_settings) = gtk4::Settings::default() {
        match mode {
            ThemeMode::System => gtk_settings.reset_property("gtk-application-prefer-dark-theme"),
            ThemeMode::Light => gtk_settings.set_gtk_application_prefer_dark_theme(false),
            ThemeMode::Dark => gtk_settings.set_gtk_application_prefer_dark_theme(true),
        }
    }
}

pub fn show_settings_window(
    app: &gtk4::Application,
    parent: Option<&gtk4::ApplicationWindow>,
    manager: &Rc<NoteManager>,
) {
    let window = gtk4::Window::builder()
        .application(app)
        .title("Stickly Settings")
        .default_width(500)
        .default_height(600)
        .modal(parent.is_some())
        .build();

    if let Some(p) = parent {
        window.set_transient_for(Some(p));
    }

    let header = gtk4::HeaderBar::new();
    header.set_show_title_buttons(true);
    window.set_titlebar(Some(&header));

    let panel = build_settings_panel(&window, manager);
    window.set_child(Some(&panel));
    window.present();
}

/// Builds the full scrollable Settings panel shared by the workspace Settings page and tray window.
pub fn build_settings_panel(
    parent_window: &gtk4::Window,
    manager: &Rc<NoteManager>,
) -> gtk4::ScrolledWindow {
    let mut current = manager.current_settings();
    current.launch_on_startup = current.launch_on_startup || is_autostart_enabled();
    let mgr_weak = Rc::downgrade(manager);
    let state: Rc<RefCell<AppSettings>> = Rc::new(RefCell::new(current));

    let scrolled = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .build();

    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    // 1. Default Reminder
    root.append(&section_heading("Default Reminder"));
    let rem_dd = gtk4::DropDown::from_strings(&[
        "None",
        "At schedule time",
        "5 minutes before",
        "10 minutes before",
        "15 minutes before",
        "30 minutes before",
        "1 hour before",
        "1 day before",
    ]);
    let rem_idx = match state.borrow().default_reminder_min {
        None => 0,
        Some(0) => 1,
        Some(5) => 2,
        Some(10) => 3,
        Some(15) => 4,
        Some(30) => 5,
        Some(60) => 6,
        Some(1440) => 7,
        _ => 4,
    };
    rem_dd.set_selected(rem_idx);
    root.append(&build_control_row("New schedule reminder", &rem_dd));
    let rem_hint = gtk4::Label::builder()
        .label("Applied to newly created schedules. You can override it per schedule.")
        .xalign(0.0)
        .wrap(true)
        .build();
    rem_hint.add_css_class("settings-hint");
    root.append(&rem_hint);

    root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // 2. External Calendar Integrations (independent, local-first)
    let (secret_banner, update_secret_banner, retry_secret_btn) = build_secret_service_banner();
    if let Some(status) = manager.secret_service_status() {
        update_secret_banner(status);
    }
    root.append(&secret_banner);

    root.append(&section_heading("Google Calendar (Optional)"));
    let (google_card, refresh_google) = build_integration_card(
        CalendarProvider::Google,
        "Two-way Google Calendar API + OAuth 2.0 PKCE.",
        parent_window,
        manager,
        Rc::clone(&update_secret_banner),
    );
    root.append(&google_card);

    root.append(&section_heading("Outlook Calendar (Optional)"));
    let (outlook_card, refresh_outlook) = build_integration_card(
        CalendarProvider::Outlook,
        "Two-way Microsoft Graph API + OAuth 2.0 PKCE.",
        parent_window,
        manager,
        Rc::clone(&update_secret_banner),
    );
    root.append(&outlook_card);

    retry_secret_btn.connect_clicked(move |_| {
        refresh_google();
        refresh_outlook();
    });

    root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // 3. General Preferences
    root.append(&section_heading("General"));
    let theme_dd = gtk4::DropDown::from_strings(&["System", "Light", "Dark"]);
    theme_dd.set_selected(state.borrow().theme_mode.to_index());
    root.append(&build_control_row("Theme", &theme_dd));

    let date_dd = gtk4::DropDown::from_strings(&[
        "Saturday, 26 December",
        "2026-12-26 (ISO)",
        "12/26/2026 (US)",
    ]);
    date_dd.set_selected(state.borrow().date_format.to_index());
    root.append(&build_control_row("Date format", &date_dd));

    let time_dd = gtk4::DropDown::from_strings(&["12-hour (2:30 PM)", "24-hour (14:30)"]);
    time_dd.set_selected(state.borrow().time_format.to_index());
    root.append(&build_control_row("Time format", &time_dd));

    let week_dd = gtk4::DropDown::from_strings(&["Monday", "Sunday"]);
    week_dd.set_selected(u32::from(state.borrow().week_start_sunday));
    root.append(&build_control_row("Week starts on", &week_dd));

    let autostart_switch = build_switch_row(
        &root,
        "Launch automatically at login",
        state.borrow().launch_on_startup,
    );
    let start_minimized_switch =
        build_switch_row(&root, "Start minimized", state.borrow().start_minimized);
    let restore_switch = build_switch_row(
        &root,
        "Restore previously open notes",
        state.borrow().restore_open_notes,
    );
    let show_auto_switch = build_switch_row(
        &root,
        "Show notes automatically",
        state.borrow().show_notes_automatically,
    );

    // Default colour picker
    let color_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let color_label = gtk4::Label::builder()
        .label("Default note colour")
        .xalign(0.0)
        .hexpand(true)
        .build();
    let swatch_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();

    let checkmarks: Rc<RefCell<Vec<(NoteColor, gtk4::Image)>>> = Rc::new(RefCell::new(Vec::new()));
    for color in NoteColor::ALL {
        let check = gtk4::Image::from_icon_name("object-select-symbolic");
        check.set_visible(color == state.borrow().default_color);
        let btn = gtk4::Button::builder()
            .child(&check)
            .tooltip_text(color.display_name())
            .build();
        btn.add_css_class("color-swatch");
        btn.add_css_class(color.swatch_css_class());

        let state_ref = Rc::clone(&state);
        let checks_ref = Rc::clone(&checkmarks);
        let mgr_ref = Weak::clone(&mgr_weak);
        btn.connect_clicked(move |_| {
            state_ref.borrow_mut().default_color = color;
            for (c, img) in checks_ref.borrow().iter() {
                img.set_visible(*c == color);
            }
            if let Some(mgr) = mgr_ref.upgrade() {
                mgr.update_settings(state_ref.borrow().clone());
            }
        });

        swatch_box.append(&btn);
        checkmarks.borrow_mut().push((color, check));
    }
    color_row.append(&color_label);
    color_row.append(&swatch_box);
    root.append(&color_row);

    root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // 4. Backup & Restore
    root.append(&section_heading("Backup & Restore"));
    let backup_desc = gtk4::Label::builder()
        .label(
            "Export or restore all notes, lists, checklists, and local calendar schedules as JSON. \
             External OAuth credentials are never exported.",
        )
        .xalign(0.0)
        .wrap(true)
        .build();
    backup_desc.set_opacity(0.75);
    root.append(&backup_desc);

    let btn_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let export_btn = gtk4::Button::with_label("Export Backup...");
    let import_btn = gtk4::Button::with_label("Restore Backup...");
    btn_row.append(&export_btn);
    btn_row.append(&import_btn);
    root.append(&btn_row);

    let log_hint = gtk4::Label::builder()
        .label(format!("Startup log: {}", startup_log_path().display()))
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    log_hint.add_css_class("settings-hint");
    root.append(&log_hint);

    scrolled.set_child(Some(&root));

    // Connect preference signals
    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    rem_dd.connect_selected_notify(move |dd| {
        let val = match dd.selected() {
            0 => None,
            1 => Some(0),
            2 => Some(5),
            3 => Some(10),
            4 => Some(15),
            5 => Some(30),
            6 => Some(60),
            7 => Some(1440),
            _ => Some(15),
        };
        state_ref.borrow_mut().default_reminder_min = val;
        if let Some(mgr) = mgr_ref.upgrade() {
            mgr.update_settings(state_ref.borrow().clone());
        }
    });

    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    theme_dd.connect_selected_notify(move |dd| {
        let mode = ThemeMode::from_index(dd.selected());
        apply_theme_preference(mode);
        state_ref.borrow_mut().theme_mode = mode;
        if let Some(mgr) = mgr_ref.upgrade() {
            mgr.update_settings(state_ref.borrow().clone());
        }
    });

    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    date_dd.connect_selected_notify(move |dd| {
        state_ref.borrow_mut().date_format = DateFormat::from_index(dd.selected());
        if let Some(mgr) = mgr_ref.upgrade() {
            mgr.update_settings(state_ref.borrow().clone());
        }
    });

    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    time_dd.connect_selected_notify(move |dd| {
        state_ref.borrow_mut().time_format = TimeFormat::from_index(dd.selected());
        if let Some(mgr) = mgr_ref.upgrade() {
            mgr.update_settings(state_ref.borrow().clone());
        }
    });

    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    week_dd.connect_selected_notify(move |dd| {
        state_ref.borrow_mut().week_start_sunday = dd.selected() == 1;
        if let Some(mgr) = mgr_ref.upgrade() {
            mgr.update_settings(state_ref.borrow().clone());
        }
    });

    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    let win_ref = parent_window.clone();
    let reverting_autostart = Rc::new(Cell::new(false));
    autostart_switch.connect_state_set(move |sw, enabled| {
        if reverting_autostart.get() {
            return glib::Propagation::Proceed;
        }
        if let Err(err) = set_autostart_enabled(enabled) {
            log_startup(&format!("Failed to update autostart entry: {err}"));
            show_info_dialog(
                &win_ref,
                "Autostart update failed",
                &format!("Could not update XDG autostart file: {err}"),
            );
            reverting_autostart.set(true);
            sw.set_active(!enabled);
            reverting_autostart.set(false);
            return glib::Propagation::Stop;
        }
        state_ref.borrow_mut().launch_on_startup = enabled;
        if let Some(mgr) = mgr_ref.upgrade() {
            mgr.update_settings(state_ref.borrow().clone());
        }
        glib::Propagation::Proceed
    });

    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    start_minimized_switch.connect_state_set(move |_, enabled| {
        state_ref.borrow_mut().start_minimized = enabled;
        if let Some(mgr) = mgr_ref.upgrade() {
            mgr.update_settings(state_ref.borrow().clone());
        }
        glib::Propagation::Proceed
    });

    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    restore_switch.connect_state_set(move |_, enabled| {
        state_ref.borrow_mut().restore_open_notes = enabled;
        if let Some(mgr) = mgr_ref.upgrade() {
            mgr.update_settings(state_ref.borrow().clone());
        }
        glib::Propagation::Proceed
    });

    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    show_auto_switch.connect_state_set(move |_, enabled| {
        state_ref.borrow_mut().show_notes_automatically = enabled;
        if let Some(mgr) = mgr_ref.upgrade() {
            mgr.update_settings(state_ref.borrow().clone());
        }
        glib::Propagation::Proceed
    });

    let win_ref = parent_window.clone();
    let mgr_ref = Weak::clone(&mgr_weak);
    export_btn.connect_clicked(move |_| {
        let dialog = gtk4::FileDialog::builder()
            .title("Export Stickly Backup")
            .initial_name("stickly-backup.json")
            .modal(true)
            .build();
        let parent_win = win_ref.clone();
        let mgr_inner = mgr_ref.clone();
        dialog.save(Some(&win_ref), None::<&gio::Cancellable>, move |res| {
            let Ok(file) = res else {
                return;
            };
            let Some(path) = file.path() else {
                return;
            };
            if let Some(mgr) = mgr_inner.upgrade() {
                match mgr.export_backup(&path) {
                    Ok(()) => {
                        show_info_dialog(&parent_win, "Backup exported", "All notes were saved.")
                    }
                    Err(err) => show_info_dialog(
                        &parent_win,
                        "Export failed",
                        &format!("Could not write backup: {err}"),
                    ),
                }
            }
        });
    });

    let win_ref = parent_window.clone();
    let mgr_ref = Weak::clone(&mgr_weak);
    import_btn.connect_clicked(move |_| {
        let dialog = gtk4::FileDialog::builder()
            .title("Restore Stickly Backup")
            .modal(true)
            .build();
        let parent_win = win_ref.clone();
        let mgr_inner = mgr_ref.clone();
        dialog.open(Some(&win_ref), None::<&gio::Cancellable>, move |res| {
            let Ok(file) = res else {
                return;
            };
            let Some(path) = file.path() else {
                return;
            };
            if let Some(mgr) = mgr_inner.upgrade() {
                match mgr.import_backup(&path) {
                    Ok(count) => show_info_dialog(
                        &parent_win,
                        "Backup restored",
                        &format!("Restored {count} note(s) into local storage."),
                    ),
                    Err(err) => show_info_dialog(
                        &parent_win,
                        "Restore failed",
                        &format!("Could not restore backup: {err}"),
                    ),
                }
            }
        });
    });

    scrolled
}

fn section_heading(text: &str) -> gtk4::Label {
    let lbl = gtk4::Label::builder().label(text).xalign(0.0).build();
    lbl.add_css_class("heading");
    lbl
}

fn build_control_row(label_text: &str, control: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let label = gtk4::Label::builder()
        .label(label_text)
        .xalign(0.0)
        .hexpand(true)
        .build();
    row.append(&label);
    row.append(control);
    row
}

fn build_secret_service_banner() -> (gtk4::Box, Rc<dyn Fn(SecretServiceStatus)>, gtk4::Button) {
    let banner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .visible(false)
        .build();
    banner.add_css_class("secret-service-warning");

    let header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let title_lbl = gtk4::Label::builder()
        .label("Linux Secret Service Required for Calendar Sync")
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .build();
    title_lbl.add_css_class("oauth-status-label");
    title_lbl.add_css_class("oauth-status-failed");

    let retry_btn = gtk4::Button::builder()
        .label("Retry")
        .valign(gtk4::Align::Center)
        .tooltip_text("Re-check Linux Secret Service availability")
        .build();
    header.append(&title_lbl);
    header.append(&retry_btn);

    let msg_lbl = gtk4::Label::builder().xalign(0.0).wrap(true).build();
    msg_lbl.add_css_class("settings-hint");

    let cmd_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .visible(false)
        .build();
    cmd_lbl.add_css_class("secret-install-cmd");

    let fallback_lbl = gtk4::Label::builder()
        .label("Local SQLite notes and calendar schedules continue to work normally.")
        .xalign(0.0)
        .wrap(true)
        .build();
    fallback_lbl.add_css_class("settings-hint");

    banner.append(&header);
    banner.append(&msg_lbl);
    banner.append(&cmd_lbl);
    banner.append(&fallback_lbl);

    let b_weak = banner.downgrade();
    let m_weak = msg_lbl.downgrade();
    let c_weak = cmd_lbl.downgrade();
    let update: Rc<dyn Fn(SecretServiceStatus)> = Rc::new(move |status: SecretServiceStatus| {
        let (Some(b), Some(m), Some(c)) = (b_weak.upgrade(), m_weak.upgrade(), c_weak.upgrade())
        else {
            return;
        };
        if status.is_available() {
            b.set_visible(false);
            return;
        }
        m.set_text(&status.user_message());
        if let Some(cmd) = status.install_command() {
            c.set_text(cmd);
            c.set_visible(true);
        } else {
            c.set_visible(false);
        }
        b.set_visible(true);
    });

    (banner, update, retry_btn)
}

fn build_integration_card(
    provider: CalendarProvider,
    note_text: &str,
    parent_window: &gtk4::Window,
    manager: &Rc<NoteManager>,
    on_secret_status: Rc<dyn Fn(SecretServiceStatus)>,
) -> (gtk4::Box, Rc<dyn Fn()>) {
    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .build();
    card.add_css_class("integration-card");

    let top = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let status_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .build();
    status_lbl.add_css_class("oauth-status-label");

    let sync_btn = gtk4::Button::builder()
        .label("Sync Now")
        .visible(false)
        .tooltip_text("Pull meetings and events from Google Calendar")
        .build();
    let primary_btn = gtk4::Button::builder()
        .label(provider.connect_button_label())
        .sensitive(true)
        .build();
    let disconnect_btn = gtk4::Button::builder()
        .label("Disconnect")
        .visible(false)
        .build();
    disconnect_btn.add_css_class("destructive-action");

    top.append(&status_lbl);
    top.append(&sync_btn);
    top.append(&primary_btn);
    top.append(&disconnect_btn);

    let meta_lbl = gtk4::Label::builder().xalign(0.0).wrap(true).build();
    meta_lbl.add_css_class("settings-hint");

    let sync_lbl = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .build();
    sync_lbl.add_css_class("settings-hint");

    card.append(&top);
    card.append(&meta_lbl);
    card.append(&sync_lbl);

    let apply_ui: Rc<dyn Fn(AuthStatus)> = {
        let s_weak = status_lbl.downgrade();
        let m_weak = meta_lbl.downgrade();
        let sb_weak = sync_btn.downgrade();
        let sl_weak = sync_lbl.downgrade();
        let p_weak = primary_btn.downgrade();
        let d_weak = disconnect_btn.downgrade();
        let mgr_weak = Rc::downgrade(manager);
        let desc = note_text.to_string();
        Rc::new(move |status: AuthStatus| {
            let (
                Some(s_lbl),
                Some(m_lbl),
                Some(s_btn),
                Some(sy_lbl),
                Some(p_btn),
                Some(d_btn),
            ) = (
                s_weak.upgrade(),
                m_weak.upgrade(),
                sb_weak.upgrade(),
                sl_weak.upgrade(),
                p_weak.upgrade(),
                d_weak.upgrade(),
            )
            else {
                return;
            };
            s_lbl.remove_css_class("oauth-status-connected");
            s_lbl.remove_css_class("oauth-status-syncing");
            s_lbl.remove_css_class("oauth-status-failed");

            let configured = oauth::load_provider_config(provider).is_some();
            let cfg_hint = if configured {
                "OAuth config: Ready"
            } else {
                "OAuth config: Not configured (click button for setup steps)"
            };
            m_lbl.set_text(&format!("{desc} {cfg_hint}"));

            let (syncing_now, last_info) = mgr_weak
                .upgrade()
                .map(|m| (m.is_calendar_syncing(provider), m.last_sync_info(provider)))
                .unwrap_or((false, None));
            if let Some(info) = last_info {
                sy_lbl.set_text(&info);
                sy_lbl.set_visible(true);
            } else {
                sy_lbl.set_visible(false);
            }

            match &status {
                AuthStatus::NotConnected => {
                    s_lbl.set_text(&format!(
                        "{} • Local SQLite remains primary storage.",
                        status.label()
                    ));
                    s_btn.set_visible(false);
                    p_btn.set_label(provider.connect_button_label());
                    p_btn.set_sensitive(true);
                    p_btn.set_tooltip_text(Some(if configured {
                        "Sign in using your default browser"
                    } else {
                        "Click to view OAuth configuration instructions"
                    }));
                    d_btn.set_visible(false);
                }
                AuthStatus::Syncing => {
                    s_lbl.add_css_class("oauth-status-syncing");
                    s_lbl.set_text(&format!(
                        "{} • Waiting for browser authentication...",
                        status.label()
                    ));
                    s_btn.set_visible(false);
                    p_btn.set_label("Cancel");
                    p_btn.set_sensitive(true);
                    p_btn.set_tooltip_text(Some("Cancel pending authentication"));
                    d_btn.set_visible(false);
                }
                AuthStatus::Connected { account } => {
                    s_lbl.add_css_class("oauth-status-connected");
                    let label = match account.as_deref() {
                        Some(acc) => format!(
                            "{} • {acc} • Stored in Linux Secret Service.",
                            status.label()
                        ),
                        None => format!(
                            "{} • Token stored securely in Linux Secret Service.",
                            status.label()
                        ),
                    };
                    s_lbl.set_text(&label);
                    let show_sync = provider == CalendarProvider::Google;
                    s_btn.set_visible(show_sync);
                    s_btn.set_sensitive(show_sync && !syncing_now);
                    s_btn.set_label(if syncing_now { "Syncing..." } else { "Sync Now" });
                    p_btn.set_label("Reconnect");
                    p_btn.set_sensitive(true);
                    p_btn.set_tooltip_text(Some("Re-authenticate in your default browser"));
                    d_btn.set_visible(true);
                }
                AuthStatus::Failed(reason) => {
                    s_lbl.add_css_class("oauth-status-failed");
                    s_lbl.set_text(&format!(
                        "{} • {reason} Local SQLite calendar remains active.",
                        status.label()
                    ));
                    s_btn.set_visible(false);
                    p_btn.set_label("Reconnect");
                    p_btn.set_sensitive(true);
                    p_btn.set_tooltip_text(Some("Retry OAuth authentication"));
                    d_btn.set_visible(true);
                }
            }
        })
    };

    let run_probe: Rc<dyn Fn()> = {
        let mgr_weak = Rc::downgrade(manager);
        let apply_probe = Rc::downgrade(&apply_ui);
        let banner_cb = on_secret_status;
        Rc::new(move || {
            let Some(mgr) = mgr_weak.upgrade() else {
                return;
            };
            let apply_inner = apply_probe.clone();
            let banner_inner = Rc::clone(&banner_cb);
            mgr.probe_oauth_connection(provider, move |svc_status, next_auth| {
                banner_inner(svc_status);
                if let Some(f) = apply_inner.upgrade() {
                    f(next_auth);
                }
            });
        })
    };

    apply_ui(manager.oauth_status(provider));
    run_probe();

    // Manual Sync Now action (pulls Google Calendar meetings into local SQLite)
    let mgr_weak = Rc::downgrade(manager);
    let apply_sync = Rc::clone(&apply_ui);
    let sb_weak = sync_btn.downgrade();
    let sl_weak = sync_lbl.downgrade();
    sync_btn.connect_clicked(move |_| {
        let Some(mgr) = mgr_weak.upgrade() else {
            return;
        };
        if mgr.is_calendar_syncing(provider) {
            return;
        }
        if let Some(btn) = sb_weak.upgrade() {
            btn.set_sensitive(false);
            btn.set_label("Syncing...");
        }
        if let Some(lbl) = sl_weak.upgrade() {
            lbl.set_text("Syncing Google Calendar...");
            lbl.set_visible(true);
        }
        let apply_cb = Rc::downgrade(&apply_sync);
        let mgr_cb = Rc::downgrade(&mgr);
        mgr.sync_calendar_provider(provider, move |_| {
            if let (Some(f), Some(m)) = (apply_cb.upgrade(), mgr_cb.upgrade()) {
                f(m.oauth_status(provider));
            }
        });
    });

    // Primary action: Connect / Reconnect / Cancel
    let mgr_weak = Rc::downgrade(manager);
    let win_ref = parent_window.clone();
    let apply_click = Rc::clone(&apply_ui);
    let probe_after = Rc::downgrade(&run_probe);
    primary_btn.connect_clicked(move |_| {
        let Some(mgr) = mgr_weak.upgrade() else {
            return;
        };
        if matches!(mgr.oauth_status(provider), AuthStatus::Syncing) {
            mgr.cancel_oauth_flow(provider);
            apply_click(AuthStatus::NotConnected);
            return;
        }
        let Some(config) = oauth::load_provider_config(provider) else {
            let (title, detail) = oauth::missing_config_dialog_text(provider);
            show_info_dialog(&win_ref, title, &detail);
            return;
        };
        let apply_cb = Rc::downgrade(&apply_click);
        let probe_cb = probe_after.clone();
        mgr.start_oauth_flow(provider, config, move |next| {
            let failed = matches!(next, AuthStatus::Failed(_));
            if let Some(f) = apply_cb.upgrade() {
                f(next);
            }
            if failed {
                if let Some(p) = probe_cb.upgrade() {
                    p();
                }
            }
        });
    });

    // Disconnect action with confirmation
    let mgr_weak = Rc::downgrade(manager);
    let win_ref = parent_window.clone();
    let apply_disc = Rc::clone(&apply_ui);
    disconnect_btn.connect_clicked(move |_| {
        let dialog = gtk4::AlertDialog::builder()
            .message(format!("Disconnect {}?", provider.display_name()))
            .detail(
                "Removes the stored refresh token from Linux Secret Service. \
                 Your local SQLite notes and schedules will not be deleted.",
            )
            .buttons(["Cancel", "Disconnect"])
            .cancel_button(0)
            .default_button(0)
            .modal(true)
            .build();
        let mgr_inner = mgr_weak.clone();
        let parent_inner = win_ref.clone();
        let apply_inner = Rc::clone(&apply_disc);
        dialog.choose(Some(&win_ref), None::<&gio::Cancellable>, move |res| {
            if !matches!(res, Ok(1)) {
                return;
            }
            if let Some(mgr) = mgr_inner.upgrade() {
                match mgr.disconnect_oauth(provider) {
                    Ok(()) => apply_inner(AuthStatus::NotConnected),
                    Err(err) => show_info_dialog(&parent_inner, "Disconnect failed", &err),
                }
            }
        });
    });

    (card, run_probe)
}

fn build_switch_row(parent: &gtk4::Box, label_text: &str, active: bool) -> gtk4::Switch {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let label = gtk4::Label::builder()
        .label(label_text)
        .xalign(0.0)
        .hexpand(true)
        .build();
    let switch = gtk4::Switch::builder()
        .active(active)
        .valign(gtk4::Align::Center)
        .build();
    row.append(&label);
    row.append(&switch);
    parent.append(&row);
    switch
}

fn show_info_dialog(parent: &gtk4::Window, title: &str, detail: &str) {
    let alert = gtk4::AlertDialog::builder()
        .message(title)
        .detail(detail)
        .buttons(["OK"])
        .default_button(0)
        .modal(true)
        .build();
    alert.show(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_exec_arg_handles_spaces() {
        assert_eq!(quote_exec_arg("/usr/bin/stickly"), "/usr/bin/stickly");
        assert_eq!(
            quote_exec_arg("/home/user/My Apps/Stickly.AppImage"),
            "\"/home/user/My Apps/Stickly.AppImage\""
        );
    }
}
