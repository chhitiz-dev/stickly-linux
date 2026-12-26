mod app;
mod checklist;
mod database;
mod models;
mod note_manager;
mod note_window;
mod settings;
mod tray;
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

    let app = SticklyApp::new(is_autostart);
    app.run_with_args(&gtk_args)
}
