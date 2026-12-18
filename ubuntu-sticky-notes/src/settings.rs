use crate::models::{AppSettings, NoteColor};
use crate::note_manager::NoteManager;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

const AUTOSTART_FILE_NAME: &str = "io.github.stickly.desktop";

pub fn autostart_desktop_path() -> PathBuf {
    glib::user_config_dir()
        .join("autostart")
        .join(AUTOSTART_FILE_NAME)
}

pub fn is_autostart_enabled() -> bool {
    autostart_desktop_path().exists()
}

/// Resolves the command line to place in `~/.config/autostart/io.github.stickly.desktop`.
/// Passes `--autostart` so login launches honor `start_minimized` and `show_notes_automatically`.
fn resolve_autostart_exec() -> String {
    if let Ok(appimage_path) = std::env::var("APPIMAGE") {
        if !appimage_path.trim().is_empty() {
            return format!("\"{}\" --autostart", appimage_path.trim());
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        return format!("\"{}\" --autostart", exe.display());
    }
    "stickly --autostart".to_string()
}

pub fn set_autostart_enabled(enabled: bool) -> std::io::Result<()> {
    let path = autostart_desktop_path();
    if !enabled {
        if path.exists() {
            fs::remove_file(path)?;
        }
        return Ok(());
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let exec_cmd = resolve_autostart_exec();
    let contents = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Stickly\n\
         Comment=Lightweight native sticky notes for Ubuntu\n\
         Exec={exec_cmd}\n\
         Icon=io.github.stickly\n\
         Terminal=false\n\
         Categories=Utility;Office;\n\
         X-GNOME-Autostart-enabled=true\n\
         X-GNOME-Autostart-Delay=2\n"
    );
    fs::write(path, contents)
}

pub fn show_settings_window(
    app: &gtk4::Application,
    parent: Option<&gtk4::ApplicationWindow>,
    manager: &Rc<NoteManager>,
) {
    let mut current = manager.current_settings();
    current.launch_on_startup = is_autostart_enabled();
    let mgr_weak = Rc::downgrade(manager);

    let window = gtk4::Window::builder()
        .application(app)
        .title("Stickly Settings")
        .default_width(420)
        .resizable(false)
        .modal(parent.is_some())
        .build();

    if let Some(p) = parent {
        window.set_transient_for(Some(p));
    }

    let header = gtk4::HeaderBar::new();
    header.set_show_title_buttons(true);
    window.set_titlebar(Some(&header));

    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(18)
        .margin_end(18)
        .build();

    let startup_heading = gtk4::Label::builder()
        .label("Startup & Restoration")
        .xalign(0.0)
        .build();
    startup_heading.add_css_class("heading");
    root.append(&startup_heading);

    let autostart_switch = build_switch_row(
        &root,
        "Launch automatically at login",
        current.launch_on_startup,
    );
    let start_minimized_switch =
        build_switch_row(&root, "Start minimized", current.start_minimized);
    let restore_switch = build_switch_row(
        &root,
        "Restore previously open notes",
        current.restore_open_notes,
    );
    let show_auto_switch = build_switch_row(
        &root,
        "Show notes automatically",
        current.show_notes_automatically,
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

    let checkmarks: Rc<RefCell<Vec<(NoteColor, gtk4::Image)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let state: Rc<RefCell<AppSettings>> = Rc::new(RefCell::new(current));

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

    // Backup & Restore
    let backup_heading = gtk4::Label::builder()
        .label("Backup & Restore")
        .xalign(0.0)
        .build();
    backup_heading.add_css_class("heading");
    root.append(&backup_heading);

    let backup_desc = gtk4::Label::builder()
        .label("Export or restore all local notes and checklists as a JSON file.")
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

    window.set_child(Some(&root));

    // Switch signals
    let state_ref = Rc::clone(&state);
    let mgr_ref = Weak::clone(&mgr_weak);
    autostart_switch.connect_state_set(move |_, enabled| {
        if let Err(err) = set_autostart_enabled(enabled) {
            eprintln!("Failed to update autostart entry: {err}");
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

    // Backup / Restore buttons
    let win_ref = window.clone();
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

    let win_ref = window.clone();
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

    window.present();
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
