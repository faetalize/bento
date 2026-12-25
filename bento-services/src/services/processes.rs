//! The app a process is of, and ending it.
//!
//! A process is its app's by its Flatpak, by the program it runs, or by the systemd scope it was
//! started in. A program run in a terminal is in the terminal's scope, and isn't the terminal.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use gio::prelude::*;

/// Programs that run others' code: which one a process runs says nothing of its app, nor does
/// having a parent that runs it too.
const INTERPRETERS: &[&str] = &[
    "bash", "bwrap", "dash", "env", "fish", "flatpak", "gjs", "java", "node", "perl", "python",
    "python3", "ruby", "sh", "zsh",
];

/// PipeWire's own programs, which use things for others.
pub(super) const PIPEWIRE: &[&str] = &[
    "pipewire",
    "pipewire-pulse",
    "pipewire-media-session",
    "wireplumber",
];

/// What uses something: an app, or a program that isn't one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct App {
    /// Its desktop entry, without `.desktop`.
    pub id: Option<String>,
    pub name: String,
    /// An icon's name or a picture's path.
    pub icon: Option<String>,
    /// The process to end it by.
    pub process: Option<Process>,
}

/// A process, by its number and when it started, which tells it from a later one of that number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Process {
    pub pid: i32,
    started: u64,
}

impl Process {
    pub fn of(pid: i32) -> Option<Self> {
        Some(Self {
            pid,
            started: Stat::read(Path::new("/proc"), pid)?.started,
        })
    }

    /// Whether it still runs.
    pub fn runs(self) -> bool {
        Self::of(self.pid) == Some(self)
    }

    /// Asks it to quit, which lets it finish what it's writing, or with `force` ends it at once.
    pub fn end(self, force: bool) {
        // Never what everything else depends on, nor a whole group, as numbers under 1 are.
        if self.pid <= 1 || self.pid == std::process::id() as i32 || !self.runs() {
            return;
        }
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        unsafe {
            libc::kill(self.pid, signal);
        }
    }
}

/// What `/proc/<pid>/stat` says.
struct Stat {
    parent: i32,
    started: u64,
}

impl Stat {
    fn read(proc: &Path, pid: i32) -> Option<Self> {
        let text = std::fs::read_to_string(proc.join(pid.to_string()).join("stat")).ok()?;
        Self::parse(&text)
    }

    fn parse(text: &str) -> Option<Self> {
        // The name, in parentheses, can hold spaces and parentheses of its own.
        let rest = &text[text.rfind(')')? + 1..];
        let mut fields = rest.split_whitespace();
        Some(Self {
            parent: fields.nth(1)?.parse().ok()?,
            started: fields.nth(17)?.parse().ok()?,
        })
    }
}

/// The program `pid` runs, by its path.
fn program(proc: &Path, pid: i32) -> Option<PathBuf> {
    let path = std::fs::read_link(proc.join(pid.to_string()).join("exe")).ok()?;
    // One replaced by an update while it runs.
    let text = path.to_str()?;
    Some(PathBuf::from(
        text.strip_suffix(" (deleted)").unwrap_or(text),
    ))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub(super) fn program_name(pid: i32) -> Option<String> {
    program(Path::new("/proc"), pid).map(|path| file_name(&path))
}

/// The process of its app that started the others: up from `pid` through the parents that run the
/// same program, as a browser's processes do.
fn main_process(proc: &Path, pid: i32) -> i32 {
    let Some(own) = program(proc, pid) else {
        return pid;
    };
    if INTERPRETERS.contains(&file_name(&own).as_str()) {
        return pid;
    }
    let mut at = pid;
    while let Some(stat) = Stat::read(proc, at) {
        if stat.parent <= 1 || program(proc, stat.parent).as_ref() != Some(&own) {
            break;
        }
        at = stat.parent;
    }
    at
}

/// What the systemd scope of a control group is named after: an app's id or its program.
#[derive(Debug, PartialEq)]
enum Scope {
    Flatpak(String),
    Other(String),
}

/// Reads `/proc/<pid>/cgroup` for the scope an app was started in, like
/// `app-flatpak-org.example.App-1234.scope` or `app-gnome-org.example.App-1234.scope`.
fn scope(cgroup: &str) -> Option<Scope> {
    let unit = cgroup.trim().rsplit('/').next()?;
    let name = unit.strip_prefix("app-")?.strip_suffix(".scope")?;
    // The number at its end, and the launcher at its start, which can be missing.
    let (name, _) = name.rsplit_once('-')?;
    let (launcher, id) = name.split_once('-').unwrap_or(("", name));
    let id = unescape(id);
    Some(if launcher == "flatpak" {
        Scope::Flatpak(id)
    } else {
        Scope::Other(id)
    })
}

/// A unit name's `\x2d` as the characters they stand for.
fn unescape(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let escaped = after
            .strip_prefix(b"x")
            .and_then(|hex| std::str::from_utf8(hex.get(..2)?).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(escaped) if byte == b'\\' => {
                bytes.push(escaped);
                rest = &after[3..];
            }
            _ => {
                bytes.push(byte);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// An installed app.
#[derive(Debug, Clone, Default)]
struct Entry {
    id: String,
    name: String,
    icon: Option<String>,
    /// The program it runs, by its file name.
    program: Option<String>,
    shown: bool,
    terminal: bool,
}

thread_local! {
    /// The installed apps, read when they're first needed and again once they changed.
    static ENTRIES: RefCell<Option<Vec<Entry>>> = const { RefCell::new(None) };
    static MONITOR: RefCell<Option<gio::AppInfoMonitor>> = const { RefCell::new(None) };
}

fn with_entries<T>(f: impl FnOnce(&[Entry]) -> T) -> T {
    MONITOR.with_borrow_mut(|monitor| {
        monitor.get_or_insert_with(|| {
            let monitor = gio::AppInfoMonitor::get();
            monitor.connect_changed(|_| ENTRIES.with_borrow_mut(|entries| *entries = None));
            monitor
        });
    });
    ENTRIES.with_borrow_mut(|entries| f(entries.get_or_insert_with(read_entries)))
}

fn read_entries() -> Vec<Entry> {
    gio::AppInfo::all()
        .into_iter()
        .filter_map(|app| {
            let id = app.id()?;
            let categories = app
                .downcast_ref::<gio_unix::DesktopAppInfo>()
                .and_then(|app| app.categories())
                .unwrap_or_default();
            Some(Entry {
                id: id.strip_suffix(".desktop").unwrap_or(&id).to_owned(),
                name: app.display_name().to_string(),
                icon: app.icon().and_then(|icon| icon_name(&icon)),
                program: app.executable().map(|path| file_name(&path)),
                shown: app.should_show(),
                terminal: categories.split(';').any(|one| one == "TerminalEmulator"),
            })
        })
        .collect()
}

/// An app's icon as the shell loads it: its name in the icon theme, or its path.
fn icon_name(icon: &gio::Icon) -> Option<String> {
    if let Some(themed) = icon.downcast_ref::<gio::ThemedIcon>() {
        return themed.names().first().map(|name| name.to_string());
    }
    let file = icon.downcast_ref::<gio::FileIcon>()?.file();
    file.path().map(|path| path.to_string_lossy().into_owned())
}

fn by_id<'a>(entries: &'a [Entry], id: &str) -> Option<&'a Entry> {
    let id = id.strip_suffix(".desktop").unwrap_or(id);
    entries
        .iter()
        .find(|entry| entry.id.eq_ignore_ascii_case(id))
}

/// The app that runs `program`: of several that do, the one named after it, or else the one
/// launchers show with the shortest id, as the others are its variants.
fn by_program<'a>(entries: &'a [Entry], program: &str) -> Option<&'a Entry> {
    if program.is_empty() || INTERPRETERS.contains(&program) {
        return None;
    }
    entries
        .iter()
        .filter(|entry| {
            let own = entry.program.as_deref();
            own.is_some_and(|own| own.eq_ignore_ascii_case(program))
        })
        .min_by_key(|entry| {
            let named = entry.id.eq_ignore_ascii_case(program);
            (!named, !entry.shown, entry.id.len())
        })
}

/// The app started in `scope`, by the id or the program it's named after. Never a terminal, which
/// what's run in it shares its scope with.
fn by_scope<'a>(entries: &'a [Entry], scope: &Scope) -> Option<&'a Entry> {
    match scope {
        Scope::Flatpak(id) => by_id(entries, id),
        Scope::Other(name) => by_id(entries, name)
            .or_else(|| by_program(entries, name))
            .filter(|entry| !entry.terminal),
    }
}

impl App {
    fn of_entry(entry: &Entry, process: Option<Process>) -> Self {
        Self {
            id: Some(entry.id.clone()),
            name: entry.name.clone(),
            icon: entry.icon.clone(),
            process,
        }
    }

    /// The app of the process `pid`, or its program, or nothing if it's gone.
    pub fn of_process(pid: i32) -> Option<Self> {
        let proc = Path::new("/proc");
        let own = program_name(pid).or_else(|| {
            let name = std::fs::read_to_string(proc.join(pid.to_string()).join("comm")).ok()?;
            Some(name.trim().to_owned())
        })?;
        let process = Process::of(main_process(proc, pid));
        let cgroup = std::fs::read_to_string(proc.join(pid.to_string()).join("cgroup"));
        let scope = scope(&cgroup.unwrap_or_default());
        Some(with_entries(|entries| {
            let flatpak = scope
                .as_ref()
                .filter(|scope| matches!(scope, Scope::Flatpak(_)));
            let entry = flatpak
                .and_then(|scope| by_scope(entries, scope))
                .or_else(|| by_program(entries, &own))
                .or_else(|| by_scope(entries, scope.as_ref()?));
            match entry {
                Some(entry) => Self::of_entry(entry, process),
                None => Self {
                    name: own,
                    process,
                    ..Self::default()
                },
            }
        }))
    }

    /// The app with the desktop entry or the Flatpak `id`.
    pub fn of_id(id: &str) -> Option<Self> {
        with_entries(|entries| by_id(entries, id).map(|entry| Self::of_entry(entry, None)))
    }

    /// The app that runs the program `name`.
    pub fn of_program(name: &str) -> Option<Self> {
        with_entries(|entries| by_program(entries, name).map(|entry| Self::of_entry(entry, None)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_says_its_app() {
        let flatpak = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
                       app-flatpak-org.example.Hearth-4821.scope\n";
        assert_eq!(
            scope(flatpak),
            Some(Scope::Flatpak("org.example.Hearth".into()))
        );
        let bento = r"0::/user.slice/app.slice/app-niri-comet\x2dstable-99.scope";
        assert_eq!(scope(bento), Some(Scope::Other("comet-stable".into())));
        assert_eq!(scope("0::/user.slice/session-2.scope"), None);
        assert_eq!(scope(""), None);
    }

    #[test]
    fn a_program_in_a_terminal_isnt_the_terminal() {
        let entry = |id: &str, program: &str, shown: bool, terminal: bool| Entry {
            id: id.into(),
            name: id.into(),
            icon: None,
            program: Some(program.into()),
            shown,
            terminal,
        };
        let entries = [
            entry("org.example.Terminal", "terminal", true, true),
            entry("comet-private-window", "comet", true, false),
            entry("comet", "comet", true, false),
            entry("org.example.Script", "python3", true, false),
        ];
        let scope = Scope::Other("terminal".into());
        assert!(by_scope(&entries, &scope).is_none());
        // The terminal itself is known by its own program.
        assert!(by_program(&entries, "terminal").is_some());
        assert_eq!(by_program(&entries, "Comet").unwrap().id, "comet");
        assert!(by_program(&entries, "python3").is_none());
        assert!(by_id(&entries, "org.example.Script.desktop").is_some());
    }

    #[test]
    fn a_stat_is_read_past_a_name_with_parentheses() {
        let stat = "4821 (a (b) c) S 4800 4821 4821 0 -1 4194560 1 0 0 0 5 6 0 0 20 0 9 0 777 1 2";
        let stat = Stat::parse(stat).unwrap();
        assert_eq!(stat.parent, 4800);
        assert_eq!(stat.started, 777);
    }

    #[test]
    fn a_process_ends_when_asked_and_its_number_alone_ends_nothing() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let process = Process::of(child.id() as i32).unwrap();
        // Another process that has its number later.
        Process {
            started: process.started + 1,
            ..process
        }
        .end(true);
        assert!(process.runs());
        process.end(false);
        assert!(!child.wait().unwrap().success());
        assert!(!process.runs());
    }
}
