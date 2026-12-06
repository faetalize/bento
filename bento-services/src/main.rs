//! bento's services: the volume, the brightness, notifications, the tray, the clipboard, the
//! weather, file search and the rest of what bento's own shell shows, read from the system and
//! handed to bento. See [`data`] for how they talk.

mod data;
mod services;

fn main() -> glib::ExitCode {
    // `--data` is what bento before the rename started `bento-shell --data` with, and changes
    // nothing. Without bento's own shell, only what bento's actions need.
    if std::env::args().any(|arg| arg == "--no-shell") {
        return data::run_no_shell();
    }
    data::run()
}
