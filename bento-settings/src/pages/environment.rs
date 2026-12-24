//! Environment Variables: every variable programs start with, wherever it's set, each value
//! tagged with who gets it.
//!
//! Three scopes, each reaching all the one before it does and more:
//!
//! - Bento: the config's `environment {}`, for apps bento opens. Applies to the next one.
//! - Session: `~/.config/environment.d`, for the whole login, in any desktop, through systemd.
//!   Applies at the next login.
//! - System: `/etc/environment`, for every user and every login. Applies at the next login, and
//!   needs admin to change.
//!
//! Variables that shell files export, like `~/.bashrc`'s, are shown with the shell's name and
//! opened in the editor, never changed: those files can hold logic this page can't follow.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::kdl::{Document, Value};
use crate::model::Category;
use crate::page::{self, PageContext};
use crate::store::{File, Store};

pub fn category() -> Category {
    Category::custom("environment", "Environment Variables", build)
        .icon("ph-terminal-window-symbolic")
        .keywords(&[
            "env",
            "environment",
            "variables",
            "export",
            "path",
            "environment.d",
        ])
        .search_item(
            "environment.variables",
            "Environment Variables",
            &["env", "export", "path"],
        )
}

/// Who gets a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Scope {
    Bento,
    Session,
    System,
}

impl Scope {
    /// Innermost first: where two reach, the inner one's value wins.
    const ALL: [Scope; 3] = [Scope::Bento, Scope::Session, Scope::System];

    fn name(self) -> &'static str {
        match self {
            Scope::Bento => "Bento",
            Scope::Session => "Session",
            Scope::System => "System",
        }
    }

    fn says(self) -> &'static str {
        match self {
            Scope::Bento => "Apps bento opens",
            Scope::Session => "Your whole login, any desktop",
            Scope::System => "Every user and every login",
        }
    }

    fn when(self) -> &'static str {
        match self {
            Scope::Bento => "Applies to apps you open from now on.",
            Scope::Session => "Applies after you log out and back in.",
            Scope::System => "Applies to everyone at their next login.",
        }
    }
}

/// What gets a scope's variables, and which scopes reach each.
const REACH: &[(&str, &[Scope])] = &[
    (
        "Apps you open, autostart lines, terminals",
        &[Scope::Bento, Scope::Session, Scope::System],
    ),
    (
        "XDG autostart, D-Bus apps, services",
        &[Scope::Session, Scope::System],
    ),
    ("Other desktops", &[Scope::Session, Scope::System]),
    ("TTY and SSH, other users", &[Scope::System]),
];

/// Where a value is set.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Scope(Scope),
    /// A shell file, by the shell that reads it, like `bash`.
    Shell(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    source: Source,
    /// `None` for a variable set to be unset, like the config's `NAME null`.
    value: Option<String>,
    file: PathBuf,
    /// Its line, from 1, in files that aren't the config.
    line: usize,
}

#[derive(Debug, Clone)]
struct Variable {
    name: String,
    entries: Vec<Entry>,
}

/// Whether `name` can be an environment variable's name.
fn variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A value without the quotes around it.
fn unquoted(value: &str) -> String {
    let value = value.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner.to_owned();
        }
    }
    value.to_owned()
}

/// A line pasted to add a variable: `export NAME=value`, fish's `set -x NAME value`, or
/// `NAME=value`.
fn read_line(text: &str) -> Option<(String, String)> {
    let text = text.trim();
    let text = text
        .strip_prefix("export ")
        .map(str::trim_start)
        .unwrap_or(text);
    if let Some(rest) = text.strip_prefix("set ") {
        let mut words = rest.split_whitespace();
        // Its flags, then the name, then the value.
        let mut exported = false;
        let mut name = None;
        for word in words.by_ref() {
            if word.starts_with('-') {
                exported |= word == "--export" || (!word.starts_with("--") && word.contains('x'));
                continue;
            }
            name = Some(word);
            break;
        }
        let name = name?;
        let value: Vec<&str> = words.collect();
        return (exported && variable_name(name))
            .then(|| (name.to_owned(), unquoted(&value.join(" "))));
    }
    let (name, value) = text.split_once('=')?;
    variable_name(name).then(|| (name.to_owned(), unquoted(value)))
}

/// The syntax of a file of `NAME=value` lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    /// `environment.d`'s, which systemd reads: a value in double quotes takes `\` escapes, one in
    /// single quotes is as it is, and `$NAME` is expanded.
    Systemd,
    /// `/etc/environment`'s, which pam_env reads: quotes around a value are taken off, and
    /// nothing in it is escaped.
    Pam,
}

/// A value as `format` reads it.
fn read_value(value: &str, format: Format) -> String {
    let value = value.trim();
    if format == Format::Pam {
        return unquoted(value);
    }
    let mut chars = value.chars();
    let mut out = String::new();
    match chars.next() {
        Some('\'') => out.extend(chars.take_while(|c| *c != '\'')),
        Some('"') => {
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    // As systemd does: these four are escaped, other backslashes stay.
                    '\\' => match chars.next() {
                        Some(next) if "\"\\`$".contains(next) => out.push(next),
                        Some(next) => {
                            out.push('\\');
                            out.push(next);
                        }
                        None => out.push('\\'),
                    },
                    c => out.push(c),
                }
            }
        }
        _ => return value.to_owned(),
    }
    out
}

/// A value written so `format` reads it back as it is.
fn written_value(value: &str, format: Format) -> String {
    let plain = !value.contains(|c: char| c.is_whitespace() || "\"'\\#`".contains(c));
    if plain {
        return value.to_owned();
    }
    match format {
        // `$` stays as it is, for systemd to expand.
        Format::Systemd => {
            let mut out = String::from('"');
            for c in value.chars() {
                if "\"\\`".contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
            out
        }
        Format::Pam => format!("\"{value}\""),
    }
}

/// `NAME=value` lines, as `environment.d` files and `/etc/environment` have them: each name with
/// its value and its line, from 1, in order.
fn assignments(text: &str, format: Format) -> Vec<(String, String, usize)> {
    text.lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (name, value) = line.split_once('=')?;
            let name = name.trim();
            variable_name(name).then(|| (name.to_owned(), read_value(value, format), idx + 1))
        })
        .collect()
}

/// `text` with `name` set to `value`: its last line changed, or a line added.
fn with_assignment(text: &str, name: &str, value: &str, format: Format) -> String {
    let line = format!("{name}={}", written_value(value, format));
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    match assignments(text, format)
        .iter()
        .rfind(|(n, _, _)| n == name)
    {
        Some((_, _, at)) => lines[at - 1] = line,
        None => lines.push(line),
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// `text` without the lines setting `name`.
fn without_assignment(text: &str, name: &str) -> String {
    // Which lines set it is the same in either syntax.
    let drop: HashSet<usize> = assignments(text, Format::Pam)
        .into_iter()
        .filter(|(n, _, _)| n == name)
        .map(|(_, _, line)| line)
        .collect();
    let kept: Vec<&str> = text
        .lines()
        .enumerate()
        .filter(|(idx, _)| !drop.contains(&(idx + 1)))
        .map(|(_, line)| line)
        .collect();
    if kept.is_empty() {
        String::new()
    } else {
        kept.join("\n") + "\n"
    }
}

/// The variables a shell file exports: `export NAME=value` for sh, bash and zsh, `set -x NAME
/// value` for fish. Each with its value and its line, from 1.
fn exported(text: &str, fish: bool) -> Vec<(String, String, usize)> {
    text.lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let line = line.trim();
            let found = if fish {
                line.starts_with("set ").then(|| read_line(line)).flatten()
            } else {
                line.strip_prefix("export ")
                    .and_then(|rest| read_line(rest.trim_start()))
            };
            found.map(|(name, value)| (name, value, idx + 1))
        })
        .collect()
}

/// `~/.config/environment.d`.
fn session_dir() -> PathBuf {
    glib::user_config_dir().join("environment.d")
}

const SYSTEM_FILE: &str = "/etc/environment";

/// The shell files read for exported variables, with the shell that reads each.
fn shell_files() -> Vec<(PathBuf, &'static str)> {
    let home = glib::home_dir();
    vec![
        (home.join(".profile"), "sh"),
        (home.join(".bash_profile"), "bash"),
        (home.join(".bashrc"), "bash"),
        (home.join(".zshenv"), "zsh"),
        (home.join(".zprofile"), "zsh"),
        (home.join(".zshrc"), "zsh"),
        (glib::user_config_dir().join("fish/config.fish"), "fish"),
    ]
}

/// The config and the files it includes that have an `environment {}`, in the order bento reads
/// them, each with its text.
fn environment_files(main: &Path) -> Vec<(PathBuf, Document)> {
    let mut files = Vec::new();
    crate::includes::walk(main, &mut |file, name, _| {
        if name == "environment" && !files.iter().any(|f: &PathBuf| f == file) {
            files.push(file.to_owned());
        }
        false
    });
    files
        .into_iter()
        .filter_map(|file| {
            let doc = Document::parse(std::fs::read_to_string(&file).ok()?).ok()?;
            Some((file, doc))
        })
        .collect()
}

/// The files of the config at `main` whose `environment {}` sets `name`, which removing it takes
/// it out of.
fn files_setting(main: &Path, name: &str) -> Vec<PathBuf> {
    let sets = |doc: &Document| {
        doc.blocks("environment")
            .iter()
            .any(|block| block.top_level().iter().any(|(n, _)| n == name))
    };
    environment_files(main)
        .into_iter()
        .filter(|(_, doc)| sets(doc))
        .map(|(file, _)| file)
        .collect()
}

/// Bento's values, each with its file, in the order bento reads them: the last of a name is the
/// one that counts. `None` is a variable set to be unset.
fn bento_values(main: &Path) -> Vec<(String, Option<String>, PathBuf)> {
    let docs = environment_files(main);
    // Each file's blocks are met one by one, with what's included between them.
    let mut met: std::collections::HashMap<PathBuf, usize> = Default::default();
    let mut values = Vec::new();
    crate::includes::walk(main, &mut |file, name, _| {
        if name != "environment" {
            return false;
        }
        let nth = met.entry(file.to_owned()).or_default();
        let block = docs
            .iter()
            .find(|(f, _)| f == file)
            .and_then(|(_, doc)| doc.blocks("environment").into_iter().nth(*nth));
        *nth += 1;
        for (name, args) in block.map(|b| b.top_level()).unwrap_or_default() {
            let value = match args.first() {
                Some(Value::Str(value)) => Some(value.clone()),
                _ => None,
            };
            values.push((name, value, file.to_owned()));
        }
        false
    });
    values
}

/// Every variable, by name, each value tagged with where it's set. Within a scope, the value
/// that counts is the last one set.
fn read(ctx: &PageContext) -> Vec<Variable> {
    let mut entries: Vec<(String, Entry)> = Vec::new();
    let mut put = |name: String, entry: Entry| {
        // A later one in the same scope or file replaces an earlier one.
        entries.retain(|(n, e)| !(*n == name && e.source == entry.source));
        entries.push((name, entry));
    };

    // Bento's, from the config and the files it includes.
    for (name, value, file) in bento_values(ctx.store.config_path()) {
        put(
            name,
            Entry {
                source: Source::Scope(Scope::Bento),
                value,
                file,
                line: 0,
            },
        );
    }

    // The session's, its files in the order systemd reads them.
    let mut session: Vec<PathBuf> = std::fs::read_dir(session_dir())
        .map(|dir| {
            dir.flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "conf"))
                .collect()
        })
        .unwrap_or_default();
    session.sort();
    for file in session {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        for (name, value, line) in assignments(&text, Format::Systemd) {
            put(
                name,
                Entry {
                    source: Source::Scope(Scope::Session),
                    value: Some(value),
                    file: file.clone(),
                    line,
                },
            );
        }
    }

    let text = std::fs::read_to_string(SYSTEM_FILE).unwrap_or_default();
    for (name, value, line) in assignments(&text, Format::Pam) {
        put(
            name,
            Entry {
                source: Source::Scope(Scope::System),
                value: Some(value),
                file: PathBuf::from(SYSTEM_FILE),
                line,
            },
        );
    }

    for (file, shell) in shell_files() {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for (name, value, line) in exported(&text, shell == "fish") {
            put(
                name,
                Entry {
                    source: Source::Shell(shell),
                    value: Some(value),
                    file: file.clone(),
                    line,
                },
            );
        }
    }

    let mut variables: Vec<Variable> = Vec::new();
    for (name, entry) in entries {
        match variables.iter_mut().find(|v| v.name == name) {
            Some(variable) => variable.entries.push(entry),
            None => variables.push(Variable {
                name,
                entries: vec![entry],
            }),
        }
    }
    let rank = |entry: &Entry| match entry.source {
        Source::Scope(scope) => Scope::ALL.iter().position(|s| *s == scope).unwrap_or(0),
        Source::Shell(_) => Scope::ALL.len(),
    };
    for variable in &mut variables {
        variable.entries.sort_by_key(rank);
    }
    variables.sort_by(|a, b| a.name.cmp(&b.name));
    variables
}

/// What waits for a change to the config to be saved, by the change's key: told whether it was.
type AfterSave = RefCell<Waiting>;
type Waiting = Vec<(String, Box<dyn FnOnce(bool)>)>;

/// Calls `then` once the store has saved the change `key`, with whether it did.
fn after_save(store: &Store, waiting: &AfterSave, key: String, then: Box<dyn FnOnce(bool)>) {
    let _ = store;
    waiting.borrow_mut().push((key, then));
}

/// Tells what waits on changes the store is done with.
fn settle(store: &Store, waiting: &AfterSave) {
    let failed = store.status().write_error.is_some();
    let done: Waiting = {
        let mut waiting = waiting.borrow_mut();
        let (done, still) = waiting
            .drain(..)
            .partition(|(key, _)| !store.is_pending(key));
        *waiting = still;
        done
    };
    for (_, then) in done {
        then(!failed);
    }
}

struct View {
    ctx: PageContext,
    column: gtk::Box,
    /// The variables shown open, kept open as the page is made again.
    expanded: RefCell<HashSet<String>>,
    changes: Cell<u32>,
    after_save: AfterSave,
}

impl View {
    fn key(&self, what: &str) -> String {
        self.changes.set(self.changes.get() + 1);
        format!("environment.{what}.{}", self.changes.get())
    }
}

fn build(ctx: &PageContext) -> gtk::Widget {
    let view = Rc::new(View {
        ctx: ctx.clone(),
        column: gtk::Box::new(gtk::Orientation::Vertical, 24),
        expanded: RefCell::default(),
        changes: Cell::new(0),
        after_save: AfterSave::default(),
    });
    refresh(&view);
    {
        let weak = Rc::downgrade(&view);
        ctx.store.subscribe(move || {
            let Some(view) = weak.upgrade() else { return };
            settle(&view.ctx.store, &view.after_save);
            if view.column.is_mapped() {
                refresh(&view);
            }
        });
    }
    // Files this page doesn't write change while it's away.
    {
        let weak = Rc::downgrade(&view);
        view.column.connect_map(move |_| {
            if let Some(view) = weak.upgrade() {
                refresh(&view);
            }
        });
    }
    let column = view.column.clone();
    page::keep_alive(&column, view);
    column.upcast()
}

fn tag(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .valign(gtk::Align::Center)
        .css_classes(["env-tag", "caption"])
        .build()
}

fn refresh(view: &Rc<View>) {
    while let Some(child) = view.column.first_child() {
        view.column.remove(&child);
    }
    let group = adw::PreferencesGroup::new();
    view.ctx.anchor("environment.variables", &group);
    let variables = read(&view.ctx);
    let editor = editor(variable_value("EDITOR", &variables));
    for variable in &variables {
        group.add(&variable_row(view, variable, &editor));
    }
    let add = adw::ButtonRow::builder()
        .title("Add Variable…")
        .start_icon_name("list-add-symbolic")
        .build();
    let weak = Rc::downgrade(view);
    add.connect_activated(move |row| {
        if let Some(view) = weak.upgrade() {
            dialog(&view, row, Draft::New);
        }
    });
    group.add(&add);
    view.column.append(&group);
    view.column.append(&how_values_combine());
}

/// Where each scope sits inside the next, drawn as boxes in boxes, with how a value passes
/// inward under it.
fn how_values_combine() -> gtk::Widget {
    let layer = |name: &str, says: &str, inner: Option<gtk::Box>| {
        let layer = gtk::Box::new(gtk::Orientation::Vertical, 10);
        layer.add_css_class("env-layer");
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&tag(name));
        let label = gtk::Label::builder()
            .label(says)
            .xalign(0.)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        head.append(&label);
        layer.append(&head);
        if let Some(inner) = inner {
            layer.append(&inner);
        }
        layer
    };
    let shells = layer("Shells", "Terminals, from ~/.bashrc and the like", None);
    let bento = layer(Scope::Bento.name(), Scope::Bento.says(), Some(shells));
    let session = layer(Scope::Session.name(), Scope::Session.says(), Some(bento));
    let system = layer(Scope::System.name(), Scope::System.says(), Some(session));

    let caption = gtk::Label::builder()
        .label(
            "Inner boxes inherit everything from outer boxes and override conflicting values. A \
             shell file can also extend an inherited value, such as PATH=~/.local/bin:$PATH.",
        )
        .xalign(0.)
        .wrap(true)
        .css_classes(["dim-label"])
        .build();

    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.append(&system);
    column.append(&caption);
    let group = adw::PreferencesGroup::builder()
        .title("How Values Combine")
        .build();
    group.add(&column);
    group.upcast()
}

fn source_name(source: &Source) -> &'static str {
    match source {
        Source::Scope(scope) => scope.name(),
        Source::Shell(shell) => shell,
    }
}

fn variable_row(
    view: &Rc<View>,
    variable: &Variable,
    editor: &Option<Vec<String>>,
) -> adw::ExpanderRow {
    let shown = |entry: &Entry| entry.value.clone().unwrap_or_else(|| String::from("Unset"));
    let subtitle = match variable.entries.as_slice() {
        [one] => shown(one),
        entries => format!("{} values", entries.len()),
    };
    // Names and values are plain text, not markup.
    let row = adw::ExpanderRow::builder()
        .use_markup(false)
        .title(&variable.name)
        .subtitle(&subtitle)
        .subtitle_lines(1)
        .expanded(view.expanded.borrow().contains(&variable.name))
        .build();
    // An expander row puts each suffix before the ones added earlier.
    for entry in variable.entries.iter().rev() {
        row.add_suffix(&tag(source_name(&entry.source)));
    }
    {
        let weak = Rc::downgrade(view);
        let name = variable.name.clone();
        row.connect_expanded_notify(move |row| {
            if let Some(view) = weak.upgrade() {
                let mut expanded = view.expanded.borrow_mut();
                if row.is_expanded() {
                    expanded.insert(name.clone());
                } else {
                    expanded.remove(&name);
                }
            }
        });
    }

    for entry in &variable.entries {
        let value = adw::ActionRow::builder()
            .use_markup(false)
            .title(shown(entry))
            .activatable(true)
            .build();
        value.add_prefix(&tag(source_name(&entry.source)));
        match entry.source {
            Source::Scope(scope) => {
                value.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                let weak = Rc::downgrade(view);
                let (name, entry) = (variable.name.clone(), entry.clone());
                value.connect_activated(move |row| {
                    if let Some(view) = weak.upgrade() {
                        let draft = Draft::Edit {
                            name: name.clone(),
                            scope,
                            value: entry.value.clone(),
                        };
                        dialog(&view, row, draft);
                    }
                });
            }
            Source::Shell(_) => {
                value.set_subtitle(&format!(
                    "{}, line {}",
                    crate::store::tilde(&entry.file),
                    entry.line
                ));
                value.add_suffix(&gtk::Image::from_icon_name("document-edit-symbolic"));
                value.set_tooltip_text(Some("Open in your editor"));
                let (file, line) = (entry.file.clone(), entry.line);
                let editor = editor.clone();
                value.connect_activated(move |row| open_in_editor(row, &editor, &file, line));
            }
        }
        row.add_row(&value);
    }

    let taken: Vec<Scope> = scopes_of(variable);
    if taken.len() < Scope::ALL.len() {
        let add = adw::ActionRow::builder()
            .title("Add Value…")
            .activatable(true)
            .build();
        add.add_prefix(&gtk::Image::from_icon_name("list-add-symbolic"));
        let weak = Rc::downgrade(view);
        let name = variable.name.clone();
        add.connect_activated(move |row| {
            if let Some(view) = weak.upgrade() {
                dialog(&view, row, Draft::Value { name: name.clone() });
            }
        });
        row.add_row(&add);
    }

    row
}

fn scopes_of(variable: &Variable) -> Vec<Scope> {
    variable
        .entries
        .iter()
        .filter_map(|e| match e.source {
            Source::Scope(scope) => Some(scope),
            Source::Shell(_) => None,
        })
        .collect()
}

/// A variable's value as this page reads it, innermost first: what a program would get.
fn variable_value(name: &str, variables: &[Variable]) -> Option<String> {
    std::env::var(name).ok().or_else(|| {
        variables
            .iter()
            .find(|v| v.name == name)?
            .entries
            .iter()
            .find_map(|e| e.value.clone())
    })
}

/// The command for the editor: `$EDITOR`, as this app has it or as the page finds it set.
fn editor(found: Option<String>) -> Option<Vec<String>> {
    let editor = found.filter(|e| !e.trim().is_empty())?;
    let words = glib::shell_parse_argv(&editor).ok()?;
    Some(
        words
            .into_iter()
            .map(|w| w.to_string_lossy().into_owned())
            .collect(),
    )
}

/// Opens `file` at `line` in the editor, in a terminal for one that runs in one, or in the
/// default app for text when there's no editor or no terminal to run it in.
fn open_in_editor(
    widget: &impl IsA<gtk::Widget>,
    editor: &Option<Vec<String>>,
    file: &Path,
    line: usize,
) {
    let terminal = glib::find_program_in_path("xdg-terminal-exec")
        .map(|path| vec![path.to_string_lossy().into_owned()]);
    if let (Some(editor), Some(terminal)) = (editor, terminal) {
        let program = Path::new(&editor[0])
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut command = terminal;
        command.extend(editor.iter().cloned());
        // The editors that take the line to open at like this.
        if ["vi", "vim", "nvim", "nano", "emacs", "kak", "micro"].contains(&program.as_str()) {
            command.push(format!("+{line}"));
        }
        command.push(file.to_string_lossy().into_owned());
        if launch(&command).is_some() {
            return;
        }
    }
    page::open_file(widget, file);
}

/// Starts `command` and leaves it running, giving its process if it started.
/// GLib reaps it when it ends, which a dropped `std::process::Child` leaves as a zombie. The
/// process has no identifier from then on, which can be before this returns, so having none doesn't
/// mean it didn't start.
fn launch(command: &[String]) -> Option<gio::Subprocess> {
    let argv: Vec<&std::ffi::OsStr> = command.iter().map(std::ffi::OsStr::new).collect();
    gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE).ok()
}

/// What the dialog does.
#[derive(Clone)]
enum Draft {
    /// A new variable.
    New,
    /// Another value for a variable.
    Value { name: String },
    /// A value that's there, `None` for one set to be unset.
    Edit {
        name: String,
        scope: Scope,
        value: Option<String>,
    },
}

/// The scopes a value can't be added to, as the variable already has one there: the variable the
/// draft is for, or for a new one, the name typed. The value being edited doesn't count.
fn taken_scopes(variables: &[Variable], draft: &Draft, typed: &str) -> Vec<Scope> {
    let name = match draft {
        Draft::New => Some(typed.trim()),
        Draft::Value { name } | Draft::Edit { name, .. } => Some(name.as_str()),
    };
    name.and_then(|name| variables.iter().find(|v| v.name == name))
        .map(scopes_of)
        .unwrap_or_default()
        .into_iter()
        .filter(|scope| !matches!(draft, Draft::Edit { scope: editing, .. } if editing == scope))
        .collect()
}

fn dialog(view: &Rc<View>, parent: &impl IsA<gtk::Widget>, draft: Draft) {
    let variables = read(&view.ctx);
    let name_of = |draft: &Draft| match draft {
        Draft::New => None,
        Draft::Value { name } | Draft::Edit { name, .. } => Some(name.clone()),
    };
    let fixed = name_of(&draft);
    let taken = taken_scopes(&variables, &draft, "");
    let first = match &draft {
        Draft::Edit { scope, .. } => *scope,
        _ => Scope::ALL
            .into_iter()
            .find(|scope| !taken.contains(scope))
            .unwrap_or(Scope::Bento),
    };
    let scope = Rc::new(Cell::new(first));

    let fields = adw::PreferencesGroup::new();
    let name_row = adw::EntryRow::builder().title("Name").build();
    let value_row = adw::EntryRow::builder()
        .use_markup(false)
        .title(fixed.as_deref().unwrap_or("Value"))
        .build();
    if fixed.is_none() {
        fields.add(&name_row);
    }
    if let Draft::Edit {
        value: Some(value), ..
    } = &draft
    {
        value_row.set_text(value);
    }
    fields.add(&value_row);

    let scopes = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let when = gtk::Label::builder()
        .xalign(0.)
        .wrap(true)
        .margin_top(8)
        .css_classes(["caption", "dim-label"])
        .build();
    let scopes_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    scopes_box.append(&scopes);
    scopes_box.append(&when);

    let page = adw::PreferencesPage::new();
    page.add(&fields);
    let scopes_group = adw::PreferencesGroup::builder()
        .title("Who Gets It")
        .build();
    scopes_group.add(&scopes_box);
    page.add(&scopes_group);

    let action = match &draft {
        Draft::Edit { .. } => "Save",
        _ => "Add",
    };
    let save = gtk::Button::builder()
        .label(action)
        .sensitive(fixed.is_some())
        .css_classes(["suggested-action"])
        .build();
    let cancel = gtk::Button::builder().label("Cancel").build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&save);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&page));
    let title = match &draft {
        Draft::New => "Add Variable",
        Draft::Value { .. } => "Add Value",
        Draft::Edit { .. } => "Edit Value",
    };
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(460)
        .content_height(560)
        .child(&toolbar)
        .build();

    if let Draft::Edit {
        name, scope: from, ..
    } = &draft
    {
        let remove = gtk::Button::builder()
            .label("Remove")
            .halign(gtk::Align::Start)
            .css_classes(["destructive-action"])
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&remove);
        page.add(&group);
        let weak = Rc::downgrade(view);
        let (name, from, dialog) = (name.clone(), *from, dialog.downgrade());
        remove.connect_clicked(move |_| {
            if let (Some(view), Some(dialog)) = (weak.upgrade(), dialog.upgrade()) {
                unset(&view, &name, from);
                dialog.close();
            }
        });
    }

    // The scopes as choices, the chosen one followed by what it reaches.
    let reaches: Rc<Vec<(Scope, gtk::Widget)>> = Rc::new(
        Scope::ALL
            .into_iter()
            .map(|option| (option, reach_row(option)))
            .collect(),
    );
    let show = {
        let (scope, when, reaches) = (scope.clone(), when.clone(), reaches.clone());
        move || {
            for (option, row) in reaches.iter() {
                row.set_visible(*option == scope.get());
            }
            let password = if scope.get() == Scope::System {
                " Needs your password."
            } else {
                ""
            };
            when.set_label(&format!("{}{password}", scope.get().when()));
        }
    };
    let mut group: Option<gtk::CheckButton> = None;
    let mut choices: Vec<(Scope, adw::ActionRow, gtk::CheckButton)> = Vec::new();
    for (option, reach) in reaches.iter() {
        let option = *option;
        let used = taken.contains(&option);
        let check = gtk::CheckButton::builder()
            .active(scope.get() == option)
            .valign(gtk::Align::Center)
            .build();
        check.set_group(group.as_ref());
        group.get_or_insert(check.clone());
        let row = adw::ActionRow::builder()
            .title(option.name())
            .subtitle(if used {
                "Has a value already"
            } else {
                option.says()
            })
            .activatable_widget(&check)
            .sensitive(!used)
            .build();
        row.add_prefix(&check);
        let (scope, show) = (scope.clone(), show.clone());
        check.connect_toggled(move |check| {
            if check.is_active() {
                scope.set(option);
                show();
            }
        });
        scopes.append(&row);
        scopes.append(reach);
        choices.push((option, row, check));
    }
    show();

    // Marks the scopes that have a value already, moving the choice off one, and says whether one
    // is left.
    let mark_taken = {
        let scope = scope.clone();
        move |taken: &[Scope]| {
            for (option, row, _) in &choices {
                let used = taken.contains(option);
                row.set_sensitive(!used);
                row.set_subtitle(if used {
                    "Has a value already"
                } else {
                    option.says()
                });
            }
            let free = choices.iter().find(|(option, ..)| !taken.contains(option));
            if taken.contains(&scope.get()) {
                if let Some((_, _, check)) = free {
                    check.set_active(true);
                }
            }
            free.is_some()
        }
    };

    // A whole line pasted into the Name field, or an `export` or `set -x` one into Value, fills
    // both: a value like `a=b` stays a value.
    if fixed.is_none() {
        let (value_target, save) = (value_row.clone(), save.clone());
        let variables = variables.clone();
        name_row.connect_changed(move |row| {
            let text = row.text().to_string();
            if let Some((name, value)) = read_line(&text)
                .filter(|_| text.contains('=') || text.trim_start().starts_with("set "))
            {
                row.set_text(&name);
                value_target.set_text(&value);
                value_target.grab_focus();
                return;
            }
            let left = mark_taken(&taken_scopes(&variables, &Draft::New, &text));
            save.set_sensitive(variable_name(text.trim()) && left);
        });
        let name_row = name_row.clone();
        value_row.connect_changed(move |row| {
            let text = row.text().to_string();
            let whole =
                text.trim_start().starts_with("export ") || text.trim_start().starts_with("set ");
            if let Some((name, value)) = read_line(&text).filter(|_| whole) {
                name_row.set_text(&name);
                row.set_text(&value);
            }
        });
    }

    {
        let dialog = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
    }
    {
        let weak = Rc::downgrade(view);
        let dialog_weak = dialog.downgrade();
        let draft = draft.clone();
        save.connect_clicked(move |_| {
            let (Some(view), Some(dialog)) = (weak.upgrade(), dialog_weak.upgrade()) else {
                return;
            };
            let name = fixed
                .clone()
                .unwrap_or_else(|| name_row.text().trim().to_owned());
            if !variable_name(&name) {
                return;
            }
            let typed = value_row.text().to_string();
            let to = scope.get();
            let value = match &draft {
                Draft::Edit { value, .. } => saved_value(value.as_deref(), &typed),
                _ => Some(typed),
            };
            let Some(value) = value else {
                // Still unset, which only Bento's config can say.
                if matches!(&draft, Draft::Edit { scope: from, .. } if *from != to) {
                    view.ctx
                        .toast("Only Bento can unset a variable. Type a value to move it.");
                    return;
                }
                dialog.close();
                return;
            };
            match &draft {
                // A value moved to another scope leaves the one it was in, once it's in the new
                // one: a password turned down leaves it where it was.
                Draft::Edit { scope: from, .. } if *from != to => {
                    let (weak, from, old) = (Rc::downgrade(&view), *from, name.clone());
                    write_then_remove(
                        |done| set(&view, &name, &value, to, done),
                        move || {
                            if let Some(view) = weak.upgrade() {
                                unset(&view, &old, from);
                            }
                        },
                    );
                }
                _ => set(&view, &name, &value, to, Box::new(|_| ())),
            }
            view.expanded.borrow_mut().insert(name);
            dialog.close();
        });
    }
    dialog.present(Some(parent));
}

/// Writes a value with `write`, which says whether it worked, and only then takes the old one
/// out with `remove`.
fn write_then_remove(write: impl FnOnce(Box<dyn FnOnce(bool)>), remove: impl FnOnce() + 'static) {
    write(Box::new(move |worked| {
        if worked {
            remove();
        }
    }));
}

/// What saving an edited value writes, given the value it had, `None` for one set to be unset, and
/// what's typed: `None` leaves it as it is.
fn saved_value(had: Option<&str>, typed: &str) -> Option<String> {
    // An unset one shows empty, so empty means nothing was typed.
    (had.is_some() || !typed.is_empty()).then(|| typed.to_owned())
}

/// What a scope reaches, as a row under its choice.
fn reach_row(scope: Scope) -> gtk::Widget {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    list.set_margin_top(6);
    list.set_margin_bottom(8);
    list.set_margin_start(52);
    list.set_margin_end(12);
    for (what, by) in REACH {
        let reaches = by.contains(&scope);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let mark = gtk::Image::from_icon_name(if reaches {
            "object-select-symbolic"
        } else {
            "list-remove-symbolic"
        });
        let label = gtk::Label::builder().label(*what).xalign(0.).build();
        if !reaches {
            mark.add_css_class("dim-label");
            label.add_css_class("dim-label");
        }
        line.append(&mark);
        line.append(&label);
        list.append(&line);
    }
    gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&list)
        .build()
        .upcast()
}

/// Sets `name` to `value` in `scope`, where that scope already sets it, or in its own file, and
/// tells `then` whether it did.
fn set(view: &Rc<View>, name: &str, value: &str, scope: Scope, then: Box<dyn FnOnce(bool)>) {
    let variables = read(&view.ctx);
    let there = variables
        .iter()
        .find(|v| v.name == name)
        .and_then(|v| v.entries.iter().find(|e| e.source == Source::Scope(scope)))
        .map(|e| e.file.clone());
    match scope {
        Scope::Bento => {
            let file = there.unwrap_or_else(|| view.ctx.store.config_path().to_owned());
            let (name, value) = (name.to_owned(), value.to_owned());
            edit_config(view, &file, then, move |doc| {
                doc.set(&["environment", &name], vec![Value::Str(value)]);
            });
        }
        Scope::Session => {
            let file = there.unwrap_or_else(|| session_dir().join("bento.conf"));
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let result = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| {
                    std::fs::write(&file, with_assignment(&text, name, value, Format::Systemd))
                });
            then(done(view, scope, result.map_err(|err| err.to_string())));
        }
        Scope::System => {
            let text = std::fs::read_to_string(SYSTEM_FILE).unwrap_or_default();
            let text = with_assignment(&text, name, value, Format::Pam);
            write_as_admin(view, scope, text, then);
        }
    }
}

/// Takes `name` out of `scope`.
fn unset(view: &Rc<View>, name: &str, scope: Scope) {
    let has = read(&view.ctx)
        .iter()
        .any(|v| v.name == name && v.entries.iter().any(|e| e.source == Source::Scope(scope)));
    if !has {
        return;
    }
    view.expanded.borrow_mut().insert(name.to_owned());
    match scope {
        Scope::Bento => {
            let mut last = None;
            for file in files_setting(view.ctx.store.config_path(), name) {
                let name = name.to_owned();
                last = Some(edit_file(view, &file, move |doc| {
                    // Every copy, so an earlier one doesn't take its place.
                    while doc.remove(&["environment", &name]) {}
                    // An `environment {}` left empty goes too.
                    if doc
                        .blocks("environment")
                        .iter()
                        .all(|block| block.top_level().is_empty())
                    {
                        while doc.remove(&["environment"]) {}
                    }
                }));
            }
            // One save writes them all.
            if let Some(key) = last {
                let weak = Rc::downgrade(view);
                after_save(
                    &view.ctx.store,
                    &view.after_save,
                    key,
                    Box::new(move |saved| {
                        if let Some(view) = weak.upgrade().filter(|_| saved) {
                            say_when(&view, Scope::Bento);
                        }
                    }),
                );
            }
        }
        Scope::Session => {
            // From every file of the session, so an earlier one doesn't take its place.
            let mut result = Ok(());
            let files: Vec<PathBuf> = std::fs::read_dir(session_dir())
                .map(|dir| dir.flatten().map(|e| e.path()).collect())
                .unwrap_or_default();
            for file in files
                .iter()
                .filter(|f| f.extension().is_some_and(|e| e == "conf"))
            {
                let text = std::fs::read_to_string(file).unwrap_or_default();
                let new = without_assignment(&text, name);
                if new != text {
                    result = result.and(std::fs::write(file, new));
                }
            }
            done(view, scope, result.map_err(|err| err.to_string()));
        }
        Scope::System => {
            let text = std::fs::read_to_string(SYSTEM_FILE).unwrap_or_default();
            write_as_admin(
                view,
                scope,
                without_assignment(&text, name),
                Box::new(|_| ()),
            );
        }
    }
}

/// Changes the config, or a file it includes, through the store, which checks it first. Once it's
/// saved, says when the change applies, and tells `then` whether it was.
fn edit_config(
    view: &Rc<View>,
    file: &Path,
    then: Box<dyn FnOnce(bool)>,
    f: impl FnOnce(&mut Document) + Send + 'static,
) {
    let key = edit_file(view, file, f);
    let weak = Rc::downgrade(view);
    after_save(
        &view.ctx.store,
        &view.after_save,
        key,
        Box::new(move |saved| {
            if let Some(view) = weak.upgrade().filter(|_| saved) {
                say_when(&view, Scope::Bento);
            }
            then(saved);
        }),
    );
}

/// Changes the config, or a file it includes, through the store, which checks it first.
fn edit_file(
    view: &Rc<View>,
    file: &Path,
    f: impl FnOnce(&mut Document) + Send + 'static,
) -> String {
    let key = view.key("bento");
    if file == view.ctx.store.config_path() {
        view.ctx.store.edit(&key, f);
    } else {
        view.ctx
            .store
            .edit_in(File::Included(file.to_owned()), &key, f);
    }
    key
}

/// Writes `/etc/environment` through pkexec, which asks for the password.
fn write_as_admin(view: &Rc<View>, scope: Scope, text: String, then: Box<dyn FnOnce(bool)>) {
    let temp = match staged(&text) {
        Ok(temp) => temp,
        Err(err) => {
            then(done(view, scope, Err(err.to_string())));
            return;
        }
    };
    // The staged file is its owner's only, so `install` gives the new one the mode everyone can
    // read it with.
    let argv = [
        std::ffi::OsStr::new("pkexec"),
        std::ffi::OsStr::new("install"),
        std::ffi::OsStr::new("-m"),
        std::ffi::OsStr::new("644"),
        temp.as_os_str(),
        std::ffi::OsStr::new(SYSTEM_FILE),
    ];
    let process = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
        Ok(process) => process,
        Err(err) => {
            let _ = std::fs::remove_file(&temp);
            let error = format!("Couldn't ask for the password: {err}");
            then(done(view, scope, Err(error)));
            return;
        }
    };
    let weak = Rc::downgrade(view);
    process.wait_check_async(None::<&gio::Cancellable>, move |result| {
        let _ = std::fs::remove_file(&temp);
        let result = result.map_err(|_| format!("{SYSTEM_FILE} wasn't changed"));
        let worked = result.is_ok();
        if let Some(view) = weak.upgrade() {
            done(&view, scope, result);
        }
        then(worked);
    });
}

/// Writes `text` to a temporary file for root to copy into place. GLib makes it new, with a name
/// no one can guess, and readable by its owner only, so another user can't make it first or change
/// it while the password is asked for.
fn staged(text: &str) -> std::io::Result<PathBuf> {
    use std::io::Write as _;

    let (fd, temp) = glib::file_open_tmp(Some("bento-environment-XXXXXX"))
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    let written = std::fs::File::from(fd).write_all(text.as_bytes());
    if let Err(err) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(err);
    }
    Ok(temp)
}

/// Shows the page again after a file it wrote itself, and says when the change applies. Gives
/// whether it was written.
fn done(view: &Rc<View>, scope: Scope, result: Result<(), String>) -> bool {
    match result {
        Ok(()) => {
            refresh(view);
            say_when(view, scope);
            true
        }
        Err(err) => {
            view.ctx.toast(&err);
            false
        }
    }
}

fn say_when(view: &Rc<View>, scope: Scope) {
    let toast = adw::Toast::new(scope.when());
    if scope != Scope::Bento {
        toast.set_button_label(Some("Log Out"));
        let toasts = view.ctx.toasts.clone();
        toast.connect_button_clicked(move |_| {
            // bento asks first.
            if let Err(err) = crate::ipc::action("quit") {
                toasts.add_toast(adw::Toast::new(&format!("Couldn't log out: {err}")));
            }
        });
    }
    view.ctx.toasts.add_toast(toast);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(name: &str, value: &str) -> Option<(String, String)> {
        Some((name.to_owned(), value.to_owned()))
    }

    #[test]
    fn a_pasted_line_is_read_as_a_name_and_a_value() {
        assert_eq!(
            read_line("export MOZ_ENABLE_WAYLAND=1"),
            pair("MOZ_ENABLE_WAYLAND", "1")
        );
        assert_eq!(read_line("EDITOR=\"nvim\""), pair("EDITOR", "nvim"));
        assert_eq!(read_line("set -gx EDITOR nvim"), pair("EDITOR", "nvim"));
        assert_eq!(
            read_line("set --export LANG 'en_US.UTF-8'"),
            pair("LANG", "en_US.UTF-8")
        );
        // Not exported, and not a variable.
        assert_eq!(read_line("set -g fish_greeting hi"), None);
        assert_eq!(read_line("1BAD=x"), None);
        assert_eq!(read_line("just words"), None);
    }

    #[test]
    fn assignments_are_changed_and_taken_out_by_their_lines() {
        let text = "# Mine.\nQT_QPA_PLATFORM=xcb\nPATH=$HOME/bin:$PATH\nQT_QPA_PLATFORM=wayland\n";
        assert_eq!(
            assignments(text, Format::Systemd),
            [
                (String::from("QT_QPA_PLATFORM"), String::from("xcb"), 2),
                (String::from("PATH"), String::from("$HOME/bin:$PATH"), 3),
                (String::from("QT_QPA_PLATFORM"), String::from("wayland"), 4),
            ]
        );
        // The last one is the one that counts, so it's the one changed.
        assert_eq!(
            with_assignment(text, "QT_QPA_PLATFORM", "eglfs", Format::Systemd),
            "# Mine.\nQT_QPA_PLATFORM=xcb\nPATH=$HOME/bin:$PATH\nQT_QPA_PLATFORM=eglfs\n"
        );
        assert_eq!(
            with_assignment("", "EDITOR", "nvim", Format::Systemd),
            "EDITOR=nvim\n"
        );
        // Taking one out takes every line, so an earlier one doesn't come back.
        assert_eq!(
            without_assignment(text, "QT_QPA_PLATFORM"),
            "# Mine.\nPATH=$HOME/bin:$PATH\n"
        );
    }

    #[test]
    fn a_bento_variable_is_taken_out_of_every_file_that_sets_it() {
        let root = std::env::temp_dir().join(format!("bento-env-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let main = root.join("config.kdl");
        std::fs::write(
            &main,
            "environment {\n    QT_QPA_PLATFORM \"xcb\"\n}\ninclude \"env.kdl\"\ninclude \"other.kdl\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("env.kdl"),
            "environment {\n    QT_QPA_PLATFORM \"wayland\"\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("other.kdl"),
            "environment {\n    EDITOR \"nvim\"\n}\n",
        )
        .unwrap();
        assert_eq!(
            files_setting(&main, "QT_QPA_PLATFORM"),
            [main.clone(), root.join("env.kdl")]
        );
    }

    #[test]
    fn a_new_variable_cant_take_a_scope_its_name_has_a_value_in() {
        let variables = [Variable {
            name: String::from("PATH"),
            entries: vec![Entry {
                source: Source::Scope(Scope::Session),
                value: Some(String::from("/bin")),
                file: PathBuf::from("10-path.conf"),
                line: 1,
            }],
        }];
        assert_eq!(
            taken_scopes(&variables, &Draft::New, "PATH"),
            [Scope::Session]
        );
        assert_eq!(taken_scopes(&variables, &Draft::New, "EDITOR"), []);
        let path = || String::from("PATH");
        assert_eq!(
            taken_scopes(&variables, &Draft::Value { name: path() }, ""),
            [Scope::Session]
        );
        let editing = Draft::Edit {
            name: path(),
            scope: Scope::Session,
            value: None,
        };
        assert_eq!(taken_scopes(&variables, &editing, ""), []);
    }

    #[test]
    fn an_unset_value_saved_without_typing_stays_unset() {
        assert_eq!(saved_value(None, ""), None);
        assert_eq!(saved_value(None, "x"), Some(String::from("x")));
        // A value emptied on purpose is empty.
        assert_eq!(saved_value(Some("a"), ""), Some(String::new()));
        assert_eq!(saved_value(Some("a"), "b"), Some(String::from("b")));
    }

    #[test]
    fn text_for_root_is_staged_where_no_one_else_can_change_it() {
        use std::os::unix::fs::PermissionsExt as _;

        let (a, b) = (staged("A=1\n").unwrap(), staged("B=2\n").unwrap());
        let (text_a, text_b) = (
            std::fs::read_to_string(&a).unwrap(),
            std::fs::read_to_string(&b).unwrap(),
        );
        let mode = std::fs::metadata(&a).unwrap().permissions().mode() & 0o777;
        let _ = (std::fs::remove_file(&a), std::fs::remove_file(&b));
        // Its own new file each time, not a name another user could make first.
        assert_ne!(a, b);
        assert_eq!((text_a.as_str(), text_b.as_str()), ("A=1\n", "B=2\n"));
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn values_are_written_so_their_file_reads_them_back_as_they_are() {
        for value in [
            "plain",
            "a b",
            "say \"hi\"",
            "back\\slash",
            "\"x\"",
            "$HOME/bin:$PATH",
        ] {
            let text = with_assignment("", "A", value, Format::Systemd);
            assert_eq!(
                assignments(&text, Format::Systemd)[0].1,
                value,
                "environment.d: {text:?}"
            );
        }
        for value in ["plain", "a b", "\"x\"", "/usr/bin:/bin"] {
            let text = with_assignment("", "A", value, Format::Pam);
            assert_eq!(
                assignments(&text, Format::Pam)[0].1,
                value,
                "/etc/environment: {text:?}"
            );
        }
        // systemd takes escapes in double quotes.
        assert_eq!(
            assignments("G=\"say \\\"hi\\\"\"\n", Format::Systemd)[0].1,
            "say \"hi\""
        );
    }

    #[test]
    fn bento_values_come_in_the_order_bento_reads_them() {
        let root = std::env::temp_dir().join(format!("bento-env-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let main = root.join("config.kdl");
        std::fs::write(
            &main,
            "environment {\n    A \"1\"\n}\ninclude \"x.kdl\"\nenvironment {\n    A \"3\"\n}\n",
        )
        .unwrap();
        std::fs::write(root.join("x.kdl"), "environment {\n    A \"2\"\n}\n").unwrap();
        let values: Vec<(String, Option<String>, PathBuf)> = bento_values(&main);
        let last = values.iter().rfind(|(name, ..)| name == "A").unwrap();
        assert_eq!(
            last,
            &(String::from("A"), Some(String::from("3")), main.clone())
        );
    }

    #[test]
    fn an_old_value_is_taken_out_only_once_the_new_one_is_written() {
        for worked in [false, true] {
            let removed = Rc::new(Cell::new(false));
            let flag = removed.clone();
            write_then_remove(|done| done(worked), move || flag.set(true));
            assert_eq!(removed.get(), worked);
        }
    }

    #[test]
    fn what_waits_on_a_change_hears_once_its_saved_and_whether_it_was() {
        crate::store::on_own_context(|| {
            let dir =
                std::env::temp_dir().join(format!("bento-env-after-save-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let config = dir.join("config.kdl");
            std::fs::write(&config, "layout {\n    gaps 8\n}\n").unwrap();
            let store = Store::load_from(config);
            let waiting = AfterSave::default();
            let heard: Rc<RefCell<Vec<bool>>> = Rc::default();

            let queue = |key: &str, gaps: Value| {
                store.edit(key, move |doc| doc.set(&["layout", "gaps"], vec![gaps]));
                let heard = heard.clone();
                after_save(
                    &store,
                    &waiting,
                    key.to_owned(),
                    Box::new(move |saved| heard.borrow_mut().push(saved)),
                );
            };
            queue("good", Value::Int(16));
            settle(&store, &waiting);
            assert!(heard.borrow().is_empty(), "not saved yet");
            store.flush();
            settle(&store, &waiting);
            assert_eq!(*heard.borrow(), [true]);

            // One the config check turns down.
            queue("bad", Value::Str(String::from("wide")));
            store.flush();
            settle(&store, &waiting);
            assert_eq!(*heard.borrow(), [true, false]);
        });
    }

    #[test]
    fn a_launched_program_is_reaped_when_it_ends() {
        let process = launch(&[String::from("true")]).unwrap();
        // It may have ended and been reaped by now.
        let Some(pid) = process.identifier() else {
            return;
        };
        let stat = format!("/proc/{pid}/stat");
        let start = std::time::Instant::now();
        // Gone, or at least not left as a zombie.
        let zombie = || {
            std::fs::read_to_string(&stat).ok().and_then(|text| {
                text.rsplit(')')
                    .next()
                    .map(|rest| rest.trim_start().starts_with('Z'))
            })
        };
        while zombie().is_some() && start.elapsed() < std::time::Duration::from_secs(3) {
            if zombie() == Some(false) {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(zombie(), None, "{pid} is still there as a zombie");
    }

    #[test]
    fn shell_files_are_read_for_what_they_export() {
        let bash = "alias ll='ls -l'\nexport EDITOR=nvim\n  export PATH=\"$HOME/.local/bin:$PATH\"\nFOO=bar\n";
        assert_eq!(
            exported(bash, false),
            [
                (String::from("EDITOR"), String::from("nvim"), 2),
                (
                    String::from("PATH"),
                    String::from("$HOME/.local/bin:$PATH"),
                    3
                ),
            ]
        );
        let fish = "set -gx EDITOR hx\nset -g theme dark\n";
        assert_eq!(
            exported(fish, true),
            [(String::from("EDITOR"), String::from("hx"), 1)]
        );
    }
}
