mod app;
mod calendar_logic;
mod calendar_view;
mod checklist;
mod database;
mod models;
mod note_manager;
mod note_window;
mod oauth;
mod settings;
mod tray;
mod workspace;
mod x11_window;

use app::SticklyApp;
use gtk4::glib;

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let is_autostart = args.iter().any(|arg| arg == "--autostart");
    let gtk_args: Vec<String> = args
        .into_iter()
        .filter(|arg| arg != "--autostart")
        .collect();

    settings::log_startup(&format!(
        "Stickly starting (autostart={is_autostart}, exe={:?})",
        std::env::current_exe().ok()
    ));

    let app = SticklyApp::new(is_autostart);
    app.run_with_args(&gtk_args)
}
