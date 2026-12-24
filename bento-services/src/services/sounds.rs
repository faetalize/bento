//! Notification sounds: which one a notification has, and playing it.
//!
//! bento has a sound of its own for normal and for critical notifications, and an app can name one
//! of the sound theme's or give a file instead. They're played with `paplay`, or `pw-play` without
//! it, which read the files and find the sound server on their own; without either, or without a
//! sound server, notifications are silent.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;

/// How long a sound plays at most, so that an app's file can't go on for an hour.
const LONGEST: Duration = Duration::from_secs(30);

/// The theme every other one falls back to.
const FALLBACK_THEME: &str = "freedesktop";

/// What a theme's sound files end in, in the order they're looked for. `disabled` is an empty file
/// that says the sound is silent.
const EXTENSIONS: [&str; 4] = ["disabled", "oga", "ogg", "wav"];

/// One of bento's own sounds, which `resources/sounds/make.py` makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Own {
    Normal,
    Critical,
}

impl Own {
    /// The sound for an urgency, as the notification spec numbers it: low has none.
    pub fn for_urgency(urgency: u8) -> Option<Self> {
        match urgency {
            0 => None,
            1 => Some(Self::Normal),
            _ => Some(Self::Critical),
        }
    }

    /// Writes the sound in `dir`, unless it's there, for a player to read, and gives its path.
    fn file(self, dir: &Path) -> Option<PathBuf> {
        let (name, bytes): (_, &[u8]) = match self {
            Self::Normal => (
                "sound-notification.oga",
                include_bytes!("../../../resources/sounds/notification.oga"),
            ),
            Self::Critical => (
                "sound-critical.oga",
                include_bytes!("../../../resources/sounds/critical.oga"),
            ),
        };
        let path = dir.join(name);
        // Another bento's may be there, with another sound.
        if std::fs::read(&path).ok().as_deref() != Some(bytes) {
            std::fs::write(&path, bytes).ok()?;
        }
        Some(path)
    }
}

/// The sound a notification comes with: the first of these that plays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sound {
    /// The sound theme's, by the name the app gave.
    pub name: Option<String>,
    /// The file the app gave.
    pub file: Option<PathBuf>,
    /// bento's own, for the notification's urgency.
    pub own: Option<Own>,
}

impl Sound {
    /// The files to try, best first. None if there's nothing to play, or the theme says the sound
    /// the app named is silent.
    fn files(&self, dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        if let Some(name) = &self.name {
            match find(name, &theme(), &roots()) {
                Some(Found::File(path)) => files.push(path),
                Some(Found::Silent) => return Vec::new(),
                None => (),
            }
        }
        // Only a regular file: a player would wait forever on a pipe nothing writes to.
        files.extend(self.file.clone().filter(|path| path.is_file()));
        files.extend(self.own.and_then(|own| own.file(dir)));
        files
    }
}

/// Plays notifications' sounds, one at a time.
pub struct SoundPlayer {
    /// Where bento's own sounds are written.
    dir: PathBuf,
    playing: RefCell<Option<Playing>>,
}

struct Playing {
    /// The notification it's for.
    id: u32,
    critical: bool,
    process: gio::Subprocess,
}

impl SoundPlayer {
    pub fn new(dir: PathBuf) -> Rc<Self> {
        Rc::new(Self {
            dir,
            playing: RefCell::default(),
        })
    }

    /// Plays the sound of the notification `id`. While another plays it's left out, so that many
    /// notifications at once don't pile their sounds up, but a critical one cuts in on one that
    /// isn't.
    pub fn play(self: &Rc<Self>, id: u32, sound: &Sound, critical: bool) {
        if let Some(playing) = &*self.playing.borrow() {
            if playing.critical || !critical {
                return;
            }
            playing.process.force_exit();
        }
        self.playing.take();

        let mut files = sound.files(&self.dir).into_iter();
        let this = self.clone();
        // The first starts right away, so that another notification knows one plays.
        let mut next = move || {
            files
                .by_ref()
                .find_map(|file| this.start(id, critical, &file))
        };
        let Some(mut process) = next() else { return };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            loop {
                let _ = process.wait_future().await;
                let Some(this) = weak.upgrade() else { return };
                let current = this.playing.borrow().as_ref().map(|p| p.process.clone());
                // Another took its place, or it was stopped.
                if current.as_ref() != Some(&process) {
                    return;
                }
                this.playing.take();
                // One that can't be read makes way for the next. One that ran too long was killed.
                if process.is_successful() || process.has_signaled() {
                    return;
                }
                match next() {
                    Some(another) => process = another,
                    None => return,
                }
            }
        });
    }

    /// Stops the sound of the notification `id`, if it's playing.
    pub fn stop(&self, id: u32) {
        let mut playing = self.playing.borrow_mut();
        if let Some(playing) = playing.take_if(|playing| playing.id == id) {
            playing.process.force_exit();
        }
    }

    fn start(&self, id: u32, critical: bool, file: &Path) -> Option<gio::Subprocess> {
        let flags = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE;
        let launcher = gio::SubprocessLauncher::new(flags);
        // PipeWire's own way to say what the arguments say to PulseAudio's, for `pw-play`.
        launcher.setenv("PIPEWIRE_PROPS", "{ bento.internal = true }", true);
        // It ends with this program, even killed.
        launcher.set_child_setup(|| unsafe {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
        });
        let command = player(file)?;
        let args: Vec<&OsStr> = command.iter().map(OsString::as_os_str).collect();
        let process = launcher.spawn(&args).ok()?;
        self.playing.replace(Some(Playing {
            id,
            critical,
            process: process.clone(),
        }));
        let running = process.downgrade();
        glib::timeout_add_local_once(LONGEST, move || {
            if let Some(process) = running.upgrade() {
                process.force_exit();
            }
        });
        Some(process)
    }
}

/// The command that plays `file`, or none without a player.
///
/// `paplay` comes first, since it plays through PulseAudio and PipeWire alike: where PulseAudio
/// has the sound and PipeWire is only there for screencasts, `pw-play` plays to nobody. The role
/// gives the sounds the volume that the sound server keeps for event sounds, and
/// `bento.internal` keeps them out of the sound page's list of apps.
fn player(file: &Path) -> Option<Vec<OsString>> {
    let (program, args): (_, &[&str]) = if let Some(paplay) = glib::find_program_in_path("paplay") {
        let args = &[
            "--client-name=bento",
            "--property=media.role=event",
            "--property=bento.internal=true",
        ];
        (paplay, args)
    } else {
        let pw_play = glib::find_program_in_path("pw-play")?;
        (pw_play, &["--media-role=Notification"])
    };
    let mut command = vec![program.into_os_string()];
    command.extend(args.iter().map(OsString::from));
    command.push(file.as_os_str().to_owned());
    Some(command)
}

/// The sound theme the desktop has, as GNOME's settings hold it.
fn theme() -> String {
    const SCHEMA: &str = "org.gnome.desktop.sound";
    const KEY: &str = "theme-name";
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .filter(|schema| schema.has_key(KEY))
        .map(|_| String::from(gio::Settings::new(SCHEMA).string(KEY)))
        .filter(|theme| !theme.is_empty())
        .unwrap_or_else(|| String::from(FALLBACK_THEME))
}

/// Where sound themes are, the user's own first.
fn roots() -> Vec<PathBuf> {
    std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .map(|dir| dir.join("sounds"))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum Found {
    File(PathBuf),
    /// The theme says it's silent.
    Silent,
}

/// Finds the sound `name` as the sound theme spec has it: in `theme`, then the themes it inherits
/// from, then the one they all fall back to, then outside any theme; and then its less specific
/// names the same way, `message-new` for `message-new-instant`.
fn find(name: &str, theme: &str, roots: &[PathBuf]) -> Option<Found> {
    // It comes from an app, and is only ever a file's name.
    if name.is_empty() || name.contains('/') {
        return None;
    }
    let mut dirs = Vec::new();
    let mut themes = Vec::new();
    add_theme(theme, roots, &mut themes, &mut dirs);
    add_theme(FALLBACK_THEME, roots, &mut themes, &mut dirs);
    dirs.extend(roots.iter().cloned());

    let mut name = name;
    loop {
        for dir in &dirs {
            for extension in EXTENSIONS {
                let path = dir.join(format!("{name}.{extension}"));
                if path.is_file() {
                    return Some(if extension == "disabled" {
                        Found::Silent
                    } else {
                        Found::File(path)
                    });
                }
            }
        }
        name = name.rsplit_once('-')?.0;
    }
}

/// Adds the folders with `theme`'s sounds to `dirs`, then those of the themes it inherits from.
/// `seen` has the themes added, which can name each other.
fn add_theme(theme: &str, roots: &[PathBuf], seen: &mut Vec<String>, dirs: &mut Vec<PathBuf>) {
    if theme.contains('/') || seen.iter().any(|other| other == theme) {
        return;
    }
    seen.push(theme.to_owned());
    let index = glib::KeyFile::new();
    let read = roots.iter().any(|root| {
        let path = root.join(theme).join("index.theme");
        index.load_from_file(path, glib::KeyFileFlags::NONE).is_ok()
    });
    if !read {
        return;
    }
    let list = |key: &str| -> Vec<String> {
        let value = index.string("Sound Theme", key).unwrap_or_default();
        let items = value.split([',', ';']).map(str::trim);
        items.filter(|s| !s.is_empty()).map(String::from).collect()
    };
    for dir in list("Directories") {
        dirs.extend(roots.iter().map(|root| root.join(theme).join(&dir)));
    }
    for parent in list("Inherits") {
        add_theme(&parent, roots, seen, dirs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_sound_is_found_in_the_theme_then_what_it_inherits_then_by_a_shorter_name() {
        let dir = std::env::temp_dir().join(format!("bento-sounds-{}", std::process::id()));
        let (own, system) = (dir.join("own"), dir.join("system"));
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let theme = |inherits: &str, directory: &str| {
            format!("[Sound Theme]\nName=A\nInherits={inherits}\nDirectories={directory}\n")
        };
        // The two inherit from each other, which has an end.
        write(own.join("glass/index.theme"), &theme("wood", "."));
        write(system.join("wood/index.theme"), &theme("glass", "stereo"));
        write(system.join("freedesktop/index.theme"), &theme("", "stereo"));
        let bell = write(own.join("glass/bell.ogg"), "");
        write(system.join("freedesktop/stereo/bell.oga"), "");
        write(own.join("glass/trash-empty.disabled"), "");
        let message = write(system.join("wood/stereo/message.oga"), "");
        let instant = write(
            system.join("freedesktop/stereo/message-new-instant.oga"),
            "",
        );
        let loose = write(system.join("loose.wav"), "");

        let roots = [own, system];
        let find = |name: &str| super::find(name, "glass", &roots);
        assert_eq!(find("bell"), Some(Found::File(bell)));
        assert_eq!(find("trash-empty"), Some(Found::Silent));
        // The whole name in any theme comes before a shorter one in a nearer theme.
        assert_eq!(find("message-new-instant"), Some(Found::File(instant)));
        assert_eq!(find("message-new-email"), Some(Found::File(message)));
        assert_eq!(find("loose"), Some(Found::File(loose)));
        assert_eq!(find("nothing-like-it"), None);
        assert_eq!(find("../freedesktop/stereo/bell"), None);
        // A theme that isn't there leaves the one they fall back to.
        assert!(super::find("bell", "gone", &roots).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn urgency_picks_bentos_own_sound_and_low_has_none() {
        let own = [0, 1, 2].map(Own::for_urgency);
        assert_eq!(own, [None, Some(Own::Normal), Some(Own::Critical)]);
    }
}
