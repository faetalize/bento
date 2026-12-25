//! bento's services: the volume, the brightness, notifications, the tray, the clipboard, the
//! weather, file search and the rest of what bento's own shell shows, read from the system and
//! handed to bento. See [`data`] for how they talk.

mod data;
mod services;

fn main() -> glib::ExitCode {
    // `--data` is what bento before the rename started `bento-shell --data` with, and changes
    // nothing. Without bento's own shell, only what bento's actions need.
    let has = |flag: &str| std::env::args().any(|arg| arg == flag);
    if has("--check-location") {
        return data::run_check_location();
    }
    if has("--find-time-zone") {
        return data::run_find_time_zone();
    }
    if has("--no-shell") {
        return data::run_no_shell();
    }
    data::run()
}
