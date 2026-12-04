//! The config behind the app.
//!
//! The app edits bento's `config.kdl` and the running engine's own file in place, changing only
//! the values it sets (see `kdl.rs`). Values shown come from the whole config as bento parses it,
//! includes, engine file and all. bento watches the files and applies changes itself.
//!
//! Parsing the config is slow next to drawing a frame, so the window never does it. Edits queue up
//! and are written together on a background thread a moment after the last one.

use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use niri_config::{engine_config_path, shell_settings_path, Config};

use crate::kdl::Document;

/// How long after the last change to save, so dragging a slider writes once.
const SAVE_DELAY: Duration = Duration::from_millis(150);

/// A change to the config, keyed by what it changes so a newer one replaces an older one.
struct Edit {
    key: String,
    file: File,
    f: Box<dyn FnOnce(&mut Document) + Send>,
}

/// Which file an edit goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum File {
    /// bento's `config.kdl`.
    Main,
    /// The running engine's own file, with its settings and binds.
    Engine,
    /// The shell's file, with its settings and binds: `shell.kdl` next to the config for bento's
    /// own shells, and the one the config names for a shell file.
    ShellSettings,
    /// A file the config includes, which has a section bento uses, like a monitor's `output`
    /// block.
    Included(PathBuf),
}

#[derive(Clone)]
pub struct Store(Rc<Inner>);

struct Inner {
    config_path: PathBuf,
    config: RefCell<Config>,
    /// Edits waiting for the next save.
    queued: RefCell<Vec<Edit>>,
    /// Keys of the edits being saved right now.
    saving: RefCell<Option<Vec<String>>>,
    status: RefCell<Status>,
    /// What the app last wrote to each file, to tell its own writes from someone else's.
    last_written: RefCell<HashMap<PathBuf, String>>,
    pending_save: RefCell<Option<glib::JoinHandle<()>>>,
    pending_reload: RefCell<Option<glib::JoinHandle<()>>>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
    /// The config and the running engine's file, with their monitors.
    monitors: RefCell<Vec<(PathBuf, gio::FileMonitor)>>,
    notifying: Cell<bool>,
}

/// Problems the app shows in a banner.
#[derive(Debug, Clone, Default)]
pub struct Status {
    /// The config doesn't load, so bento keeps running its last good one, and the app can't edit
    /// a file it can't parse.
    pub config_error: Option<String>,
    /// The last change would have broken the config, so it wasn't saved.
    pub write_error: Option<String>,
}

/// What a save on the background thread comes back with.
struct Saved {
    /// Each file written, with its new text.
    written: Vec<(PathBuf, String)>,
    config: Config,
}

impl Store {
    pub fn load() -> Self {
        Self::load_from(config_path())
    }

    pub fn load_from(config_path: PathBuf) -> Self {
        let store = Self(Rc::new(Inner {
            config_path,
            config: RefCell::new(Config::default()),
            queued: RefCell::new(Vec::new()),
            saving: RefCell::new(None),
            status: RefCell::new(Status::default()),
            last_written: RefCell::new(HashMap::new()),
            pending_save: RefCell::new(None),
            pending_reload: RefCell::new(None),
            listeners: RefCell::new(Vec::new()),
            monitors: RefCell::new(Vec::new()),
            notifying: Cell::new(false),
        }));
        let result = load(&store.0.config_path);
        store.apply_load(result);
        store.watch();
        store
    }

    pub fn config_path(&self) -> &Path {
        &self.0.config_path
    }

    /// The running engine's own file, which may not exist yet: a built-in engine's by its name,
    /// and an engine file's as the config names it, if it does.
    pub fn engine_path(&self) -> Option<PathBuf> {
        engine_config_path(&self.0.config_path, &self.0.config.borrow().tiling)
    }

    /// The shell's file, which may not exist yet: `shell.kdl` next to the config for bento's own
    /// shells, and a shell file's as the config names it, if it does.
    pub fn shell_path(&self) -> Option<PathBuf> {
        shell_settings_path(&self.0.config_path, &self.0.config.borrow())
    }

    /// The shell's file as it is now, empty when there's none or it has an error.
    pub fn shell_settings(&self) -> niri_config::ShellSettings {
        self.shell_settings_read().unwrap_or_default()
    }

    /// The shell's file as it is now, empty when there's none, or that it has an error.
    pub fn shell_settings_read(&self) -> Result<niri_config::ShellSettings, String> {
        let text = self
            .shell_path()
            .and_then(|path| fs::read_to_string(path).ok());
        match text {
            Some(text) => niri_config::ShellSettings::parse(&text).map_err(|err| err.to_string()),
            None => Ok(niri_config::ShellSettings::default()),
        }
    }

    /// The user's binds and the actions they turned off, in the config, the engine's file and the
    /// shell's, as bento reads them.
    pub fn user_binds(&self) -> (Vec<niri_config::binds::Bind>, Vec<niri_config::Action>) {
        let config = self.config();
        let shell = self.shell_settings();
        let binds = config.binds.0.iter().cloned();
        let unbound = config.unbound.iter().cloned();
        (
            binds
                .chain(shell.binds.into_iter().map(|(_, b)| b))
                .collect(),
            unbound
                .chain(shell.unbound.into_iter().map(|(_, a)| a))
                .collect(),
        )
    }

    /// The folder of the config, where new files for engines and shells go.
    pub fn config_dir(&self) -> PathBuf {
        let dir = self.0.config_path.parent().unwrap_or(Path::new(""));
        dir.to_owned()
    }

    pub fn config(&self) -> Ref<'_, Config> {
        self.0.config.borrow()
    }

    pub fn status(&self) -> Status {
        self.0.status.borrow().clone()
    }

    /// Calls `f` whenever the config changes, from the app or from outside.
    pub fn subscribe(&self, f: impl Fn() + 'static) {
        self.0.listeners.borrow_mut().push(Rc::new(f));
    }

    fn notify(&self) {
        // A listener that triggers another notification would otherwise loop.
        if self.0.notifying.replace(true) {
            return;
        }
        let listeners = self.0.listeners.borrow().clone();
        for listener in listeners {
            listener();
        }
        self.0.notifying.set(false);
    }

    /// Whether a change to `key` hasn't reached the config yet. Rows showing it keep what the
    /// person set instead of the old value.
    pub fn is_pending(&self, key: &str) -> bool {
        self.0.queued.borrow().iter().any(|edit| edit.key == key)
            || self
                .0
                .saving
                .borrow()
                .as_ref()
                .is_some_and(|keys| keys.iter().any(|k| k == key))
    }

    /// Queues a change to the config, saved shortly after the last one. `key` names what it
    /// changes, so a newer change to the same thing replaces the older one.
    pub fn edit(&self, key: &str, f: impl FnOnce(&mut Document) + Send + 'static) {
        self.edit_in(File::Main, key, f);
    }

    /// Queues a change like [`Store::edit`], to `file`. It replaces an older change of the same
    /// `key` to the same file only: one change can write both files under one key, like a bind's
    /// to the config and the engine's file.
    pub fn edit_in(&self, file: File, key: &str, f: impl FnOnce(&mut Document) + Send + 'static) {
        let mut queued = self.0.queued.borrow_mut();
        queued.retain(|edit| edit.key != key || edit.file != file);
        queued.push(Edit {
            key: key.to_owned(),
            file,
            f: Box::new(f),
        });
        drop(queued);
        self.schedule_save();
    }

    fn schedule_save(&self) {
        if let Some(pending) = self.0.pending_save.take() {
            pending.abort();
        }
        let store = self.clone();
        let source = after(SAVE_DELAY, move || {
            store.0.pending_save.take();
            store.save();
        });
        self.0.pending_save.replace(Some(source));
    }

    fn save(&self) {
        // One save at a time; edits made meanwhile go in the next one.
        if self.0.saving.borrow().is_some() || self.0.queued.borrow().is_empty() {
            return;
        }
        let edits = self.0.queued.take();
        self.0
            .saving
            .replace(Some(edits.iter().map(|edit| edit.key.clone()).collect()));

        let path = self.0.config_path.clone();
        let store = self.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || save(&path, edits))
                .await
                .unwrap_or_else(|_| Err(String::from("Saving stopped unexpectedly")));
            store.0.saving.replace(None);
            store.apply_save(result);
            if !store.0.queued.borrow().is_empty() {
                store.schedule_save();
            }
        });
    }

    fn apply_save(&self, result: Result<Saved, String>) {
        match result {
            Ok(saved) => {
                self.0.last_written.borrow_mut().extend(saved.written);
                self.0.config.replace(saved.config);
                let mut status = self.0.status.borrow_mut();
                status.write_error = None;
                status.config_error = None;
            }
            Err(err) => self.0.status.borrow_mut().write_error = Some(err),
        }
        self.watch();
        self.notify();
    }

    /// Saves queued changes right away, on this thread. For closing the window and for tests.
    pub fn flush(&self) {
        if let Some(pending) = self.0.pending_save.take() {
            pending.abort();
        }
        let edits = self.0.queued.take();
        if !edits.is_empty() {
            let result = save(&self.0.config_path, edits);
            self.apply_save(result);
        }
    }

    fn apply_load(&self, result: Result<Config, String>) {
        let mut status = self.0.status.borrow_mut();
        match result {
            Ok(config) => {
                self.0.config.replace(config);
                status.config_error = None;
            }
            Err(err) => status.config_error = Some(err),
        }
        drop(status);
        self.watch();
    }

    /// Re-reads the config, on a background thread.
    pub fn reload(&self) {
        let path = self.0.config_path.clone();
        let store = self.clone();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || load(&path))
                .await
                .unwrap_or_else(|_| Err(String::from("Loading stopped unexpectedly")));
            store.apply_load(result);
            store.notify();
        });
    }

    /// Watches the config and the running engine's file, which changes with the engine.
    fn watch(&self) {
        let paths: Vec<PathBuf> = [
            Some(self.0.config_path.clone()),
            self.engine_path(),
            self.shell_path(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut monitors = self.0.monitors.borrow_mut();
        monitors.retain(|(path, _)| paths.contains(path));
        for path in paths {
            if monitors.iter().any(|(watched, _)| *watched == path) {
                continue;
            }
            if let Some(monitor) = self.monitor(&path) {
                monitors.push((path, monitor));
            }
        }
    }

    fn monitor(&self, path: &Path) -> Option<gio::FileMonitor> {
        let file = gio::File::for_path(path);
        let monitor = file
            .monitor_file(
                gio::FileMonitorFlags::WATCH_MOVES,
                None::<&gio::Cancellable>,
            )
            .ok()?;
        let store = Rc::downgrade(&self.0);
        monitor.connect_changed(move |_, _, _, event| {
            if matches!(
                event,
                gio::FileMonitorEvent::ChangesDoneHint
                    | gio::FileMonitorEvent::Created
                    | gio::FileMonitorEvent::Deleted
                    | gio::FileMonitorEvent::Renamed
                    | gio::FileMonitorEvent::MovedIn
            ) {
                if let Some(inner) = store.upgrade() {
                    Store(inner).schedule_reload();
                }
            }
        });
        Some(monitor)
    }

    fn schedule_reload(&self) {
        if let Some(pending) = self.0.pending_reload.take() {
            pending.abort();
        }
        let store = self.clone();
        let source = after(Duration::from_millis(150), move || {
            store.0.pending_reload.take();
            let last_written = store.0.last_written.borrow();
            let changed = store.0.monitors.borrow().iter().any(|(path, _)| {
                let on_disk = fs::read_to_string(path).ok();
                on_disk.as_ref() != last_written.get(path)
            });
            drop(last_written);
            if changed {
                store.reload();
            }
        });
        self.0.pending_reload.replace(Some(source));
    }
}

/// Applies edits to the config, the files it includes, the engine's file and the shell's, and
/// writes them, if bento accepts the result. Runs off the main thread.
fn save(path: &Path, edits: Vec<Edit>) -> Result<Saved, String> {
    let (included_edits, edits): (Vec<_>, Vec<_>) = edits
        .into_iter()
        .partition(|edit| matches!(edit.file, File::Included(_)));
    // Included files are read from disk as the config is checked, so they're written first, and
    // put back if the config doesn't check out.
    let included = write_included(included_edits)?;
    match save_files(path, edits) {
        Ok(mut saved) => {
            let written = included.into_iter().map(|(path, _, text)| (path, text));
            saved.written.extend(written);
            Ok(saved)
        }
        Err(err) => {
            put_back(&included);
            Err(err)
        }
    }
}

/// An included file written: its path, its text before, if it was there, and its text now.
type Included = (PathBuf, Option<String>, String);

/// Applies and writes the edits to included files, each file once with its edits in order.
fn write_included(edits: Vec<Edit>) -> Result<Vec<Included>, String> {
    let mut by_file: Vec<(PathBuf, Vec<Edit>)> = Vec::new();
    for edit in edits {
        let File::Included(path) = edit.file.clone() else {
            continue;
        };
        match by_file.iter_mut().find(|(file, _)| *file == path) {
            Some((_, list)) => list.push(edit),
            None => by_file.push((path, vec![edit])),
        }
    }
    let mut written = Vec::new();
    for (path, edits) in by_file {
        let before = fs::read_to_string(&path).ok();
        let result = apply(&path, edits).and_then(|text| write(&path, &text).map(|()| text));
        match result {
            Ok(text) => written.push((path, before, text)),
            Err(err) => {
                put_back(&written);
                return Err(err);
            }
        }
    }
    Ok(written)
}

/// Puts included files back the way they were.
fn put_back(written: &[Included]) {
    for (path, before, _) in written {
        let result = match before {
            Some(text) => write(path, text),
            None => fs::remove_file(path).map_err(|err| err.to_string()),
        };
        if let Err(err) = result {
            glib::g_warning!(
                "bento-settings",
                "couldn't put {} back: {err}",
                path.display()
            );
        }
    }
}

/// Applies edits to the config, the engine's file and the shell's, and writes them, if bento
/// accepts the result.
fn save_files(path: &Path, edits: Vec<Edit>) -> Result<Saved, String> {
    let (shell_edits, edits): (Vec<_>, Vec<_>) = edits
        .into_iter()
        .partition(|edit| edit.file == File::ShellSettings);
    let (engine_edits, main_edits): (Vec<_>, Vec<_>) = edits
        .into_iter()
        .partition(|edit| edit.file == File::Engine);
    let engine_changes = !engine_edits.is_empty();
    let main = apply(path, main_edits)?;

    // The engine's file is known once the config says which engine runs, which an edit may have
    // just changed.
    let mut engine = None;
    let parsed = Config::parse_with_engine(path, &main, |engine_path| {
        let text = apply(engine_path, engine_edits);
        let result = text.clone().map_err(std::io::Error::other);
        engine = Some((engine_path.to_owned(), text));
        result
    });
    let engine = match engine {
        Some((path, text)) => Some((path, text?)),
        None => None,
    };
    // Check the whole config first, so a bad value never reaches bento.
    let config = parsed.config.map_err(|err| describe(&err))?;
    if engine_changes && engine.is_none() {
        return Err(String::from(
            "The engine has no settings file to write to; pick one on the Engine page",
        ));
    }

    // The shell's file is known once the config says which shell runs, as with the engine's.
    let mut shell = None;
    if !shell_edits.is_empty() {
        let Some(shell_path) = shell_settings_path(path, &config) else {
            return Err(String::from(
                "The shell has no settings file to write to; pick one on the Shell page",
            ));
        };
        let text = apply(&shell_path, shell_edits)?;
        niri_config::ShellSettings::parse(&text).map_err(|err| describe(&err))?;
        shell = Some((shell_path, text));
    }

    let mut written = vec![(path.to_owned(), main)];
    // Only an edit creates the engine's file, or the shell's settings.
    written.extend(engine.filter(|_| engine_changes));
    written.extend(shell);
    for (path, text) in &written {
        write(path, text)?;
    }
    Ok(Saved { written, config })
}

/// Applies edits to the file at `path` as it is now, so changes made elsewhere since are kept.
fn apply(path: &Path, edits: Vec<Edit>) -> Result<String, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("Couldn't read {}: {err}", path.display())),
    };
    if edits.is_empty() {
        return Ok(text);
    }
    let mut doc = Document::parse(text).map_err(|err| describe(&err))?;
    for edit in edits {
        (edit.f)(&mut doc);
    }
    Ok(doc.text().to_owned())
}

/// Writes `text` to `path` if it changed, creating the engine's directory if needed.
fn write(path: &Path, text: &str) -> Result<(), String> {
    if fs::read_to_string(path).is_ok_and(|on_disk| on_disk == text) {
        return Ok(());
    }
    // Write through a symlink rather than replacing it, for a config kept in a dotfiles repo. The
    // temporary file sits next to the real one so the rename stays on one disk.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let tmp = target.with_extension("kdl.tmp");
    target
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&tmp, text))
        .and_then(|()| fs::rename(&tmp, &target))
        .map_err(|err| format!("Couldn't write {}: {err}", target.display()))
}

fn load(path: &Path) -> Result<Config, String> {
    Config::load(path)
        .config
        .map_err(|err| describe(err.as_ref()))
}

/// bento's config path: `$NIRI_CONFIG`, or `config.kdl` in bento's config directory.
fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("NIRI_CONFIG").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    glib::user_config_dir().join("bento").join("config.kdl")
}

/// Renders a config error the way bento's own messages read, without colors.
/// Runs `f` once after `delay` on this thread's main context, which a store's timers belong to,
/// so stores on different threads never share one.
fn after(delay: Duration, f: impl FnOnce() + 'static) -> glib::JoinHandle<()> {
    glib::spawn_future_local(async move {
        glib::timeout_future(delay).await;
        f();
    })
}

/// Runs a test on a main context of its own: tests run on threads side by side, and a store's
/// timers belong to its thread's context.
#[cfg(test)]
pub fn on_own_context(test: impl FnOnce()) {
    glib::MainContext::new()
        .with_thread_default(test)
        .expect("a new main context is free to use");
}

pub fn describe(err: &dyn miette::Diagnostic) -> String {
    let handler =
        miette::GraphicalReportHandler::new_themed(miette::GraphicalTheme::unicode_nocolor());
    let mut out = String::new();
    if handler.render_report(&mut out, err).is_err() {
        out = err.to_string();
    }
    out.trim_end().to_owned()
}

/// Shortens a path under the home directory to `~/...`, the way a config would spell it.
pub fn tilde(path: &Path) -> String {
    match path.strip_prefix(glib::home_dir()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kdl::{option_properties, option_values, Value};
    use crate::model::{BoolStyle, Input, Setting};

    /// Edits run on another thread, so the settings they use live for the whole program.
    fn leak(setting: Setting) -> &'static Setting {
        Box::leak(Box::new(setting))
    }

    #[test]
    fn edits_land_in_the_config() {
        on_own_context(|| {
            let dir =
                std::env::temp_dir().join(format!("bento-settings-test-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let config_path = dir.join("config.kdl");
            let text = "// Touchpad.\ninput {\n    touchpad {\n        tap\n        natural-scroll // yes\n    }\n}\n\nlayout {\n    gaps 16\n}\n";
            fs::write(&config_path, text).unwrap();

            let store = Store::load_from(config_path.clone());
            assert!(store.config().input.touchpad.natural_scroll);

            let natural_scroll = leak(
                Setting::switch("", "input.touchpad.natural-scroll", |c| {
                    c.input.touchpad.natural_scroll
                })
                .style(BoolStyle::Presence),
            );
            let focus_ring = leak(
                Setting::switch("", "layout.focus-ring", |c| !c.layout.focus_ring.off)
                    .style(BoolStyle::OnOff),
            );
            let numlock = leak(Setting::switch("", "input.keyboard.numlock", |c| {
                c.input.keyboard.numlock
            }));
            store.edit(natural_scroll.path, move |doc| {
                natural_scroll.write(doc, Input::Bool(false))
            });
            store.edit(focus_ring.path, move |doc| {
                focus_ring.write(doc, Input::Bool(false))
            });
            store.edit(numlock.path, move |doc| {
                numlock.write(doc, Input::Bool(false))
            });
            store.flush();

            assert_eq!(
                fs::read_to_string(&config_path).unwrap(),
                "// Touchpad.\ninput {\n    touchpad {\n        tap\n    }\n    keyboard {\n        numlock false\n    }\n}\n\nlayout {\n    gaps 16\n    focus-ring {\n        off\n    }\n}\n"
            );
            let config = store.config();
            assert!(config.input.touchpad.tap);
            assert!(!config.input.touchpad.natural_scroll);
            assert!(config.layout.focus_ring.off);
            drop(config);

            // Turning it back on swaps `off` for `on`.
            store.edit(focus_ring.path, move |doc| {
                focus_ring.write(doc, Input::Bool(true))
            });
            store.flush();
            assert!(!store.config().layout.focus_ring.off);
            assert!(fs::read_to_string(&config_path)
                .unwrap()
                .contains("    focus-ring {\n        on\n    }\n"));

            // A value bento rejects isn't written.
            let gaps = leak(Setting::number("", "layout.gaps", |c| c.layout.gaps));
            let before = fs::read_to_string(&config_path).unwrap();
            store.edit(gaps.path, move |doc| gaps.write(doc, Input::Number(-5.)));
            store.flush();
            assert_eq!(fs::read_to_string(&config_path).unwrap(), before);
            assert!(store.status().write_error.is_some());

            fs::remove_dir_all(&dir).unwrap();
        });
    }

    #[test]
    fn edits_to_an_included_file_land_there_and_go_back_if_the_config_breaks() {
        on_own_context(|| {
            let dir = std::env::temp_dir()
                .join(format!("bento-settings-included-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let config_path = dir.join("config.kdl");
            let outputs = dir.join("outputs.kdl");
            fs::write(&config_path, "include \"outputs.kdl\"\n").unwrap();
            let before = "output \"DP-1\" {\n    scale 1\n}\n";
            fs::write(&outputs, before).unwrap();

            let store = Store::load_from(config_path.clone());
            let included = File::Included(outputs.clone());
            store.edit_in(included.clone(), "scale", |doc| {
                doc.edit_named_block(
                    "output",
                    |name| name == "DP-1",
                    "DP-1",
                    |block| block.set(&["scale"], vec![Value::Float(1.5)]),
                )
            });
            store.flush();
            assert!(fs::read_to_string(&outputs).unwrap().contains("scale 1.5"));
            assert_eq!(
                fs::read_to_string(&config_path).unwrap(),
                "include \"outputs.kdl\"\n"
            );
            assert_eq!(store.config().outputs.0[0].scale.map(|s| s.0), Some(1.5));

            // One that leaves the config invalid isn't kept.
            let written = fs::read_to_string(&outputs).unwrap();
            store.edit_in(included, "bad", |doc| {
                doc.set(&["no-such-setting"], Vec::new())
            });
            store.flush();
            assert!(store.status().write_error.is_some());
            assert_eq!(fs::read_to_string(&outputs).unwrap(), written);

            fs::remove_dir_all(&dir).unwrap();
        });
    }

    #[test]
    fn engine_edits_land_in_the_engine_file() {
        on_own_context(|| {
            let dir =
                std::env::temp_dir().join(format!("bento-settings-engine-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let config_path = dir.join("config.kdl");
            let text = "tiling {\n    layout \"niri\"\n}\n";
            fs::write(&config_path, text).unwrap();
            let engine_path = dir.join("engines").join("niri.kdl");

            let store = Store::load_from(config_path.clone());
            assert_eq!(store.engine_path(), Some(engine_path.clone()));

            // Editing the main config leaves the engine's file alone.
            store.edit("layout.gaps", |doc| {
                doc.set(&["layout", "gaps"], vec![Value::Int(8)])
            });
            store.flush();
            assert!(!engine_path.exists());

            store.edit_in(File::Engine, "settings.gravity", |doc| {
                doc.set(&["settings", "gravity"], vec![Value::Bool(true)])
            });
            store.flush();
            assert_eq!(
                fs::read_to_string(&engine_path).unwrap(),
                "settings {\n    gravity true\n}\n"
            );
            assert!(!fs::read_to_string(&config_path)
                .unwrap()
                .contains("gravity"));
            assert_eq!(
                store.config().tiling.settings,
                [(
                    String::from("gravity"),
                    vec![niri_config::TilingOption::Bool(true)]
                )]
            );

            fs::remove_dir_all(&dir).unwrap();
        });
    }

    #[test]
    fn gradients_are_written_as_properties_and_colors_as_strings() {
        on_own_context(|| {
            use niri_ipc::{LayoutEngineGradient, LayoutEngineOptionValue as OptionValue};

            let dir =
                std::env::temp_dir().join(format!("bento-settings-paint-{}", std::process::id()));
            fs::create_dir_all(dir.join("engines")).unwrap();
            let config_path = dir.join("config.kdl");
            fs::write(&config_path, "tiling {\n    layout \"niri\"\n}\n").unwrap();
            let engine_path = dir.join("engines").join("niri.kdl");
            fs::write(
                &engine_path,
                "output \"DP-2\" {\n    settings {\n        insert-hint-gradient from=\"#000\" to=\"#fff\"\n    }\n}\n",
            )
            .unwrap();

            let store = Store::load_from(config_path);
            let gradient = Some(OptionValue::Gradient(LayoutEngineGradient {
                from: String::from("#80c8ff"),
                to: String::from("#c7ff7f80"),
                angle: Some(45.),
                relative_to: Some(String::from("view")),
                color_space: None,
            }));
            let color = Some(OptionValue::String(String::from("#112233")));
            let (gradient_, color_) = (gradient.clone(), color.clone());
            store.edit_in(
                File::Engine,
                "settings.tab-indicator-active-gradient",
                move |doc| {
                    doc.set_node(
                        &["settings", "tab-indicator-active-gradient"],
                        option_values(&gradient_),
                        option_properties(&gradient_),
                    )
                },
            );
            store.edit_in(
                File::Engine,
                "settings.tab-indicator-active-color",
                move |doc| {
                    doc.set(
                        &["settings", "tab-indicator-active-color"],
                        option_values(&color_),
                    )
                },
            );
            store.flush();

            let text = fs::read_to_string(&engine_path).unwrap();
            assert_eq!(
                text,
                "output \"DP-2\" {\n    settings {\n        insert-hint-gradient from=\"#000\" to=\"#fff\"\n    }\n}\n\nsettings {\n    tab-indicator-active-gradient from=\"#80c8ff\" to=\"#c7ff7f80\" angle=45 relative-to=\"view\"\n    tab-indicator-active-color \"#112233\"\n}\n"
            );

            // The file is what bento reads, and the output's settings stay.
            let config = store.config();
            assert_eq!(config.tiling.settings.len(), 2);
            assert_eq!(config.tiling.output_settings.len(), 1);
            drop(config);
            assert!(option_properties(&color).is_empty());
            assert!(option_values(&gradient).is_empty());
            assert!(option_properties(&None).is_empty());

            fs::remove_dir_all(&dir).unwrap();
        });
    }

    #[test]
    fn engine_edits_keep_window_rules_and_typed_settings() {
        on_own_context(|| {
            use niri_ipc::LayoutEngineOptionValue as OptionValue;

            let dir =
                std::env::temp_dir().join(format!("bento-settings-rules-{}", std::process::id()));
            fs::create_dir_all(dir.join("engines")).unwrap();
            let config_path = dir.join("config.kdl");
            fs::write(&config_path, "tiling {\n    layout \"niri\"\n}\n").unwrap();
            let engine_path = dir.join("engines").join("niri.kdl");
            let engine = "\
// Mine.
settings {
    default-column-width
    center-focused-column \"always\"
}

// Terminals open wide.
window-rule {
    match app-id=\"kitty\"
    default-column-width \"67%\"
}

binds {
    Mod+L { focus-column-right; }
}
";
            fs::write(&engine_path, engine).unwrap();

            let store = Store::load_from(config_path);
            assert_eq!(store.config().tiling.window_rules.len(), 1);
            assert!(store.config().tiling.settings[0].1.is_empty());

            // A list is written as several values, and a size with no value as a bare name.
            let widths = Some(OptionValue::List(vec![
                OptionValue::String(String::from("33%")),
                OptionValue::String(String::from("800")),
            ]));
            store.edit_in(File::Engine, "settings.preset-column-widths", move |doc| {
                doc.set(
                    &["settings", "preset-column-widths"],
                    option_values(&widths),
                )
            });
            store.edit_in(File::Engine, "settings.default-column-width", |doc| {
                doc.set(&["settings", "default-column-width"], option_values(&None))
            });
            store.flush();

            let text = fs::read_to_string(&engine_path).unwrap();
            assert_eq!(
                text,
                engine.replace(
                    "    center-focused-column \"always\"\n",
                    "    center-focused-column \"always\"\n    preset-column-widths \"33%\" \"800\"\n"
                )
            );
            let config = store.config();
            assert_eq!(config.tiling.window_rules.len(), 1);
            assert_eq!(config.tiling.settings.len(), 3);
            assert_eq!(config.tiling.settings[2].1.len(), 2);
            drop(config);

            fs::remove_dir_all(&dir).unwrap();
        });
    }
}
