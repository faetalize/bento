//! The installed apps, as pages pick them: by name and icon, with the command each runs and its
//! Flatpak id.

use std::path::Path;

use gtk::prelude::*;
use gtk::{gio, glib};

/// What an app runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Command {
    /// A program and its arguments, run as they are.
    Words(Vec<String>),
    /// A line for `sh`.
    Line(String),
}

impl Command {
    /// A command line read as a person types it: words, unless it needs a shell for pipes,
    /// variables, `~` and the like, or doesn't split into words.
    pub(super) fn from_text(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let first = text.split_whitespace().next().unwrap_or_default();
        // `FOO=bar program` sets a variable, which only a shell does.
        let needs_shell =
            text.contains(|c| "|&;<>()$`*?~{}[]\n".contains(c)) || first.contains('=');
        if needs_shell {
            return Some(Command::Line(text.to_owned()));
        }
        match glib::shell_parse_argv(text) {
            Ok(words) => Some(Command::Words(
                words
                    .into_iter()
                    .map(|w| w.to_string_lossy().into_owned())
                    .collect(),
            )),
            Err(_) => Some(Command::Line(text.to_owned())),
        }
    }

    /// As a person reads it, quoting words that need it.
    pub(super) fn text(&self) -> String {
        match self {
            Command::Words(words) => words
                .iter()
                .map(|word| {
                    if !word.is_empty()
                        && !word.contains(|c: char| c.is_whitespace() || "'\"\\".contains(c))
                    {
                        word.clone()
                    } else {
                        format!("'{}'", word.replace('\'', r"'\''"))
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
            Command::Line(line) => line.clone(),
        }
    }

    /// The Flatpak app it runs, like `me.proton.Pass` for `flatpak run --branch=stable
    /// me.proton.Pass`.
    pub(super) fn flatpak_id(&self) -> Option<&str> {
        let Command::Words(words) = self else {
            return None;
        };
        let program = Path::new(words.first()?).file_name()?;
        if program != "flatpak" {
            return None;
        }
        // `flatpak run --option com.example.App`: the app is its id.
        let mut rest = words.iter().skip_while(|word| *word != "run").skip(1);
        rest.find(|word| !word.starts_with('-')).map(String::as_str)
    }
}

/// A command line from a `.desktop` file with its field codes, like `%U`, taken out.
pub(super) fn without_field_codes(exec: &str) -> String {
    let words: Vec<String> = exec
        .split_whitespace()
        .filter(|word| !(word.len() == 2 && word.starts_with('%') && word != &"%%"))
        .map(|word| word.replace("%%", "%"))
        .collect();
    words.join(" ")
}

/// An installed app.
#[derive(Clone)]
pub(super) struct App {
    pub(super) name: String,
    pub(super) icon: Option<gio::Icon>,
    /// The program it runs, by its file name.
    pub(super) program: Option<String>,
    pub(super) command: Option<Command>,
    /// Its `.desktop` file's name, like `firefox.desktop`.
    pub(super) id: Option<String>,
}

impl App {
    /// Its Flatpak id, for an app Flatpak installed.
    pub(super) fn flatpak_id(&self) -> Option<&str> {
        self.command.as_ref()?.flatpak_id()
    }
}

/// The apps a launcher shows, by name.
pub(super) fn installed_apps() -> Vec<App> {
    let mut apps: Vec<App> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show())
        .map(|app| App {
            name: app.display_name().to_string(),
            icon: app.icon(),
            program: app
                .executable()
                .and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned())),
            command: app
                .commandline()
                .and_then(|line| Command::from_text(&without_field_codes(&line.to_string_lossy()))),
            id: app.id().map(|id| id.to_string()),
        })
        .collect();
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// The installed app a command starts: the one with that command, or the Flatpak it runs, or
/// the one whose program it is.
pub(super) fn app_of<'a>(apps: &'a [App], command: &Command) -> Option<&'a App> {
    let Command::Words(words) = command else {
        return None;
    };
    if let Some(app) = apps
        .iter()
        .find(|app| app.command.as_ref() == Some(command))
    {
        return Some(app);
    }
    let program = Path::new(words.first()?).file_name()?.to_string_lossy();
    if program == "flatpak" {
        return app_with_id(apps, &format!("{}.desktop", command.flatpak_id()?));
    }
    apps.iter()
        .find(|app| app.program.as_deref() == Some(&*program))
}

pub(super) fn app_with_id<'a>(apps: &'a [App], id: &str) -> Option<&'a App> {
    apps.iter().find(|app| app.id.as_deref() == Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Command {
        Command::Words(words.iter().map(|w| (*w).to_owned()).collect())
    }

    #[test]
    fn a_command_needs_a_shell_only_for_what_only_a_shell_does() {
        assert_eq!(
            Command::from_text("firefox 'about:blank'"),
            Some(words(&["firefox", "about:blank"]))
        );
        for line in [
            "waybar | tee log",
            "foo && bar",
            "echo $HOME",
            "swaybg -i ~/bg.png",
            "MOZ_ENABLE_WAYLAND=1 firefox",
        ] {
            assert_eq!(
                Command::from_text(line),
                Some(Command::Line(line.to_owned()))
            );
        }
    }

    #[test]
    fn a_command_finds_its_app_and_a_flatpak_finds_its_own() {
        let app = |id: &str, program: &str, command: &[&str]| App {
            name: id.to_owned(),
            icon: None,
            program: Some(program.to_owned()),
            command: Some(words(command)),
            id: Some(format!("{id}.desktop")),
        };
        let apps = [
            app(
                "org.other.App",
                "flatpak",
                &["flatpak", "run", "org.other.App"],
            ),
            app(
                "com.github.wwmm.easyeffects",
                "flatpak",
                &["flatpak", "run", "com.github.wwmm.easyeffects"],
            ),
            app("steam", "steam", &["/usr/bin/steam"]),
        ];
        let found =
            |command: &[&str]| app_of(&apps, &words(command)).and_then(|app| app.id.clone());
        assert_eq!(
            found(&[
                "flatpak",
                "run",
                "--command=easyeffects",
                "com.github.wwmm.easyeffects",
                "--service-mode"
            ]),
            Some(String::from("com.github.wwmm.easyeffects.desktop"))
        );
        assert_eq!(
            found(&["steam", "-silent"]),
            Some(String::from("steam.desktop"))
        );
        assert_eq!(found(&["flatpak", "run", "org.missing.App"]), None);
    }

    #[test]
    fn a_flatpak_is_known_by_the_id_it_runs() {
        // How Flatpak writes a desktop file's Exec.
        let exported = words(&[
            "/usr/bin/flatpak",
            "run",
            "--branch=stable",
            "--arch=x86_64",
            "--command=proton-pass",
            "me.proton.Pass",
        ]);
        assert_eq!(exported.flatpak_id(), Some("me.proton.Pass"));
        assert_eq!(words(&["/usr/bin/firefox"]).flatpak_id(), None);
        assert_eq!(
            Command::Line(String::from("flatpak run x")).flatpak_id(),
            None
        );
    }
}
