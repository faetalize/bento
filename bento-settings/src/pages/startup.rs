//! Startup Apps: what starts with bento, and the environment bento starts things with.
//!
//! Three kinds, named as they are:
//!
//! - XDG autostart: the `.desktop` files in `~/.config/autostart`, which any desktop starts, and
//!   which apps' own "start at login" switches write.
//! - Bento autostart: the config's `spawn-at-startup` lines, which run a program directly.
//! - Bento shell autostart: its `spawn-sh-at-startup` lines, which run a line through `sh`.
//!
//! A line pasted from somewhere, like one a program's docs give for niri or Hyprland, is read for
//! what it runs and which kind it is.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::kdl::{Document, Value};
use crate::model::Category;
use crate::page::{self, PageContext};
use crate::store::File;

pub fn category() -> Category {
    Category::custom("startup", "Startup Apps", build)
        .icon("ph-rocket-launch-symbolic")
        .keywords(&[
            "autostart",
            "login",
            "spawn at startup",
            "spawn-sh-at-startup",
            "xdg",
        ])
        .search_item(
            "startup.apps",
            "Startup Apps",
            &["autostart", "login", "start", "add"],
        )
        .search_item(
            "startup.environment",
            "Environment",
            &["variables", "env", "export"],
        )
}

/// How something starts with bento.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Xdg,
    Bento,
    BentoShell,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Xdg, Kind::Bento, Kind::BentoShell];

    fn label(self) -> &'static str {
        match self {
            Kind::Xdg => "XDG autostart",
            Kind::Bento => "Bento autostart",
            Kind::BentoShell => "Bento shell autostart",
        }
    }

    /// The config's node for it.
    fn node(self) -> Option<&'static str> {
        match self {
            Kind::Xdg => None,
            Kind::Bento => Some("spawn-at-startup"),
            Kind::BentoShell => Some("spawn-sh-at-startup"),
        }
    }
}

/// What starts.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    /// A program and its arguments, run as they are.
    Words(Vec<String>),
    /// A line for `sh`.
    Line(String),
}

impl Command {
    /// A command line read as a person types it: words, unless it needs a shell for pipes,
    /// variables, `~` and the like, or doesn't split into words.
    fn from_text(text: &str) -> Option<Self> {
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

    /// The Bento kind that runs it.
    fn bento_kind(&self) -> Kind {
        match self {
            Command::Words(_) => Kind::Bento,
            Command::Line(_) => Kind::BentoShell,
        }
    }

    /// As a person reads it, quoting words that need it.
    fn text(&self) -> String {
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

    /// The arguments of its config node.
    fn args(&self) -> Vec<Value> {
        match self {
            Command::Words(words) => words.iter().map(|w| Value::Str(w.clone())).collect(),
            Command::Line(line) => vec![Value::Str(line.clone())],
        }
    }

    /// As a `.desktop` file's `Exec` spells it, quoted as the spec asks.
    fn exec(&self) -> String {
        let quote = |word: &str| {
            let reserved = |c: char| c.is_whitespace() || "\"'\\><~|&;$*?#()`".contains(c);
            let word = word.replace('%', "%%");
            if word.is_empty() || word.contains(reserved) {
                let mut out = String::from('"');
                for c in word.chars() {
                    if "\"`$\\".contains(c) {
                        out.push('\\');
                    }
                    out.push(c);
                }
                out.push('"');
                out
            } else {
                word
            }
        };
        match self {
            Command::Words(words) => words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" "),
            Command::Line(line) => format!("sh -c {}", quote(line)),
        }
    }
}

/// What a pasted line runs, which kind it is when the line says, and where it's from.
#[derive(Debug, PartialEq)]
struct Pasted {
    command: Command,
    kind: Option<Kind>,
    from: Option<&'static str>,
}

/// Reads a pasted line: one from a niri or bento config, like `spawn-at-startup "qs" "-c"
/// "noctalia-shell"`, a Hyprland `exec-once = …`, a Sway or i3 `exec …`, or a command.
fn read_pasted(text: &str) -> Option<Pasted> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("//") && !line.starts_with('#'))?;

    // niri's and bento's.
    for (node, kind) in [
        ("spawn-sh-at-startup", Kind::BentoShell),
        ("spawn-at-startup", Kind::Bento),
    ] {
        if line.starts_with(node) {
            let doc = Document::parse(line.to_owned()).ok()?;
            let (_, args) = doc.top_level().into_iter().next()?;
            let words: Vec<String> = args
                .into_iter()
                .filter_map(|arg| match arg {
                    Value::Str(word) => Some(word),
                    _ => None,
                })
                .collect();
            let command = match kind {
                Kind::BentoShell => Command::Line(words.first()?.clone()),
                _ if words.is_empty() => return None,
                _ => Command::Words(words),
            };
            return Some(Pasted {
                command,
                kind: Some(kind),
                from: Some("a niri or bento config"),
            });
        }
    }

    // Hyprland's `exec-once = …` and `exec = …`.
    for keyword in ["exec-once", "exec"] {
        if let Some(rest) = line.strip_prefix(keyword) {
            if let Some(rest) = rest.trim_start().strip_prefix('=') {
                let command = Command::from_text(rest)?;
                return Some(Pasted {
                    kind: Some(command.bento_kind()),
                    command,
                    from: Some("a Hyprland config"),
                });
            }
        }
    }

    // Sway's and i3's `exec …` and `exec_always …`.
    for keyword in ["exec_always", "exec"] {
        if let Some(rest) = line.strip_prefix(keyword) {
            if rest.starts_with(char::is_whitespace) {
                let rest = rest.trim_start();
                let rest = rest.strip_prefix("--no-startup-id").unwrap_or(rest);
                let command = Command::from_text(rest)?;
                return Some(Pasted {
                    kind: Some(command.bento_kind()),
                    command,
                    from: Some("a Sway or i3 config"),
                });
            }
        }
    }

    Some(Pasted {
        command: Command::from_text(line)?,
        kind: None,
        from: None,
    })
}

/// A command line from a `.desktop` file with its field codes, like `%U`, taken out.
fn without_field_codes(exec: &str) -> String {
    let words: Vec<String> = exec
        .split_whitespace()
        .filter(|word| !(word.len() == 2 && word.starts_with('%') && word != &"%%"))
        .map(|word| word.replace("%%", "%"))
        .collect();
    words.join(" ")
}

/// An installed app.
#[derive(Clone)]
struct App {
    name: String,
    icon: Option<gio::Icon>,
    /// The program it runs, by its file name.
    program: Option<String>,
    command: Option<Command>,
    /// Its `.desktop` file's name, like `firefox.desktop`.
    id: Option<String>,
}

fn installed_apps() -> Vec<App> {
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
fn app_of<'a>(apps: &'a [App], command: &Command) -> Option<&'a App> {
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
        // `flatpak run --option com.example.App`: the app is its id.
        let mut rest = words.iter().skip_while(|word| *word != "run").skip(1);
        let id = rest.find(|word| !word.starts_with('-'))?;
        return app_with_id(apps, &format!("{id}.desktop"));
    }
    apps.iter()
        .find(|app| app.program.as_deref() == Some(&*program))
}

fn app_with_id<'a>(apps: &'a [App], id: &str) -> Option<&'a App> {
    apps.iter().find(|app| app.id.as_deref() == Some(id))
}

/// `.desktop` files go here.
fn autostart_dir() -> PathBuf {
    glib::user_config_dir().join("autostart")
}

/// Where an app's `.desktop` file is, by its id.
fn desktop_file(id: &str) -> Option<PathBuf> {
    std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .map(|dir| dir.join("applications").join(id))
        .find(|path| path.is_file())
}

/// Something that starts with bento.
struct Entry {
    kind: Kind,
    command: Option<Command>,
    /// What it's called: the app's name, or what it runs.
    title: String,
    icon: Option<gio::Icon>,
    /// Its `.desktop` file, or the config file with its line.
    file: PathBuf,
    /// The line's arguments, for one in the config.
    args: Vec<Value>,
}

fn entries(ctx: &PageContext, apps: &[App]) -> Vec<Entry> {
    let mut entries = Vec::new();

    let mut desktop: Vec<PathBuf> = std::fs::read_dir(autostart_dir())
        .map(|dir| {
            dir.flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "desktop"))
                .collect()
        })
        .unwrap_or_default();
    desktop.sort();
    for path in desktop {
        let file = glib::KeyFile::new();
        if file
            .load_from_file(&path, glib::KeyFileFlags::NONE)
            .is_err()
        {
            continue;
        }
        const GROUP: &str = "Desktop Entry";
        // A hidden one counts as removed, and one switched off doesn't start.
        let off = file.boolean(GROUP, "Hidden").unwrap_or(false)
            || !file
                .boolean(GROUP, "X-GNOME-Autostart-enabled")
                .unwrap_or(true);
        if off {
            continue;
        }
        let command = file
            .string(GROUP, "Exec")
            .ok()
            .and_then(|exec| Command::from_text(&without_field_codes(&exec)));
        let title = file
            .locale_string(GROUP, "Name", None)
            .map(|name| name.to_string())
            .unwrap_or_else(|_| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        // Its own icon, or the app's: one an app writes for itself often has none.
        let app = path
            .file_name()
            .and_then(|name| app_with_id(apps, &name.to_string_lossy()))
            .or_else(|| command.as_ref().and_then(|command| app_of(apps, command)));
        let icon = file
            .string(GROUP, "Icon")
            .ok()
            .and_then(|icon| gio::Icon::for_string(&icon).ok())
            .or_else(|| app.and_then(|app| app.icon.clone()));
        entries.push(Entry {
            kind: Kind::Xdg,
            command,
            title,
            icon,
            file: path,
            args: Vec::new(),
        });
    }

    crate::includes::walk(ctx.store.config_path(), &mut |file, name, args| {
        let kind = Kind::ALL.into_iter().find(|kind| kind.node() == Some(name));
        let words: Vec<String> = args
            .iter()
            .filter_map(|arg| match arg {
                Value::Str(word) => Some(word.clone()),
                _ => None,
            })
            .collect();
        let command = match kind {
            Some(Kind::Bento) if !words.is_empty() => Command::Words(words),
            Some(Kind::BentoShell) if !words.is_empty() => Command::Line(words[0].clone()),
            _ => return false,
        };
        let app = app_of(apps, &command);
        entries.push(Entry {
            kind: kind.expect("matched above"),
            title: app.map_or_else(|| command.text(), |app| app.name.clone()),
            icon: app.and_then(|app| app.icon.clone()),
            command: Some(command),
            file: file.to_owned(),
            args: args.to_vec(),
        });
        false
    });
    entries
}

struct View {
    ctx: PageContext,
    column: gtk::Box,
    apps: RefCell<Option<Rc<Vec<App>>>>,
    /// Makes each queued change its own, so a second one doesn't replace the first.
    changes: Cell<u32>,
}

impl View {
    fn apps(&self) -> Rc<Vec<App>> {
        self.apps
            .borrow_mut()
            .get_or_insert_with(|| Rc::new(installed_apps()))
            .clone()
    }

    fn key(&self, what: &str) -> String {
        self.changes.set(self.changes.get() + 1);
        format!("startup.{what}.{}", self.changes.get())
    }

    /// Changes the config file `file`, the config itself or a file it includes.
    fn edit(&self, file: &Path, what: &str, f: impl FnOnce(&mut Document) + Send + 'static) {
        let key = self.key(what);
        if file == self.ctx.store.config_path() {
            self.ctx.store.edit(&key, f);
        } else {
            self.ctx
                .store
                .edit_in(File::Included(file.to_owned()), &key, f);
        }
    }
}

fn build(ctx: &PageContext) -> gtk::Widget {
    let view = Rc::new(View {
        ctx: ctx.clone(),
        column: gtk::Box::new(gtk::Orientation::Vertical, 24),
        apps: RefCell::new(None),
        changes: Cell::new(0),
    });
    refresh(&view);
    {
        let weak = Rc::downgrade(&view);
        ctx.store.subscribe(move || {
            if let Some(view) = weak.upgrade().filter(|view| view.column.is_mapped()) {
                refresh(&view);
            }
        });
    }
    // Apps add themselves to XDG autostart while the page is away.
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

fn refresh(view: &Rc<View>) {
    while let Some(child) = view.column.first_child() {
        view.column.remove(&child);
    }
    view.column.append(&apps_group(view));
    view.column.append(&environment_group(view));
}

fn remove_button(tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build()
}

fn apps_group(view: &Rc<View>) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder()
        .title("Startup Apps")
        .description("Started with bento, each the way its subtitle says.")
        .build();
    view.ctx.anchor("startup.apps", &group);

    let apps = view.apps();
    for entry in entries(&view.ctx, &apps) {
        let command = entry
            .command
            .as_ref()
            .map(Command::text)
            .unwrap_or_default();
        let subtitle = if entry.title == command || command.is_empty() {
            entry.kind.label().to_owned()
        } else {
            format!("{} · {command}", entry.kind.label())
        };
        // Names and commands are plain text, not markup.
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&entry.title)
            .subtitle(&subtitle)
            .subtitle_lines(1)
            .build();
        let image = match &entry.icon {
            Some(icon) => gtk::Image::from_gicon(icon),
            None => gtk::Image::from_icon_name("utilities-terminal-symbolic"),
        };
        image.set_pixel_size(32);
        row.add_prefix(&image);

        let remove = remove_button("Remove");
        let weak = Rc::downgrade(view);
        remove.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            match entry.kind.node() {
                None => {
                    if let Err(err) = std::fs::remove_file(&entry.file) {
                        view.ctx.toast(&format!("Couldn't remove it: {err}"));
                    }
                    refresh(&view);
                }
                Some(node) => {
                    let args = entry.args.clone();
                    view.edit(&entry.file, "remove", move |doc| {
                        doc.remove_top_level(node, &args);
                    });
                }
            }
        });
        row.add_suffix(&remove);
        group.add(&row);
    }

    let add = adw::ButtonRow::builder()
        .title("Add…")
        .start_icon_name("list-add-symbolic")
        .build();
    let weak = Rc::downgrade(view);
    add.connect_activated(move |row| {
        if let Some(view) = weak.upgrade() {
            add_dialog(&view, row);
        }
    });
    group.add(&add);
    group.upcast()
}

/// Picks an app or takes a command or a pasted line, and the kind it starts as.
fn add_dialog(view: &Rc<View>, parent: &impl IsA<gtk::Widget>) {
    let kinds: Vec<&str> = Kind::ALL.iter().map(|kind| kind.label()).collect();
    let kind_row = adw::ComboRow::builder()
        .title("Start As")
        .model(&gtk::StringList::new(&kinds))
        .build();
    let command_row = adw::EntryRow::builder()
        .title("Command, or a Line to Paste")
        .build();
    // What the command or the pasted line reads as.
    let read_row = adw::ActionRow::builder()
        .use_markup(false)
        .title("Runs")
        .visible(false)
        .css_classes(["property"])
        .build();
    let top = adw::PreferencesGroup::new();
    top.add(&kind_row);
    top.add(&command_row);
    top.add(&read_row);

    let search = adw::EntryRow::builder().title("Search Apps").build();
    search.add_prefix(&gtk::Image::from_icon_name("system-search-symbolic"));
    let list = adw::PreferencesGroup::builder().title("Apps").build();
    list.add(&search);

    let page = adw::PreferencesPage::new();
    page.add(&top);
    page.add(&list);

    let add = gtk::Button::builder()
        .label("Add")
        .sensitive(false)
        .css_classes(["suggested-action"])
        .build();
    let cancel = gtk::Button::builder().label("Cancel").build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&add);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&page));

    let dialog = adw::Dialog::builder()
        .title("Add Startup App")
        .content_width(480)
        .content_height(640)
        .child(&toolbar)
        .build();

    // The app picked, while the command is still its command.
    let picked: Rc<RefCell<Option<App>>> = Rc::default();

    // Each change of the command says what it reads as, and a pasted config line picks its kind.
    {
        let (add, kind_row, picked, read_row) = (
            add.clone(),
            kind_row.clone(),
            picked.clone(),
            read_row.clone(),
        );
        command_row.connect_changed(move |row| {
            let pasted = read_pasted(&row.text());
            add.set_sensitive(pasted.is_some());
            if picked.borrow().as_ref().is_some_and(|app| {
                app.command.as_ref().map(Command::text) != Some(row.text().to_string())
            }) {
                picked.replace(None);
            }
            let Some(pasted) = pasted else {
                read_row.set_visible(false);
                return;
            };
            let current = Kind::ALL[kind_row.selected() as usize];
            let kind = match pasted.kind {
                Some(kind) => kind,
                // Bento's two kinds follow the command: a line for `sh` is Bento shell autostart.
                None if current != Kind::Xdg => pasted.command.bento_kind(),
                None => current,
            };
            if kind != current {
                kind_row
                    .set_selected(Kind::ALL.iter().position(|k| *k == kind).unwrap_or(0) as u32);
            }
            read_row.set_title(&match pasted.from {
                Some(from) => format!("Runs, from {from}"),
                None => String::from("Runs"),
            });
            read_row.set_subtitle(&pasted.command.text());
            read_row.set_visible(true);
        });
    }

    // The installed apps, filtered by the search.
    let rows: Rc<RefCell<Vec<(adw::ActionRow, String)>>> = Rc::default();
    for app in view.apps().iter().filter(|app| app.command.is_some()) {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&app.name)
            .activatable(true)
            .build();
        let image = match &app.icon {
            Some(icon) => gtk::Image::from_gicon(icon),
            None => gtk::Image::from_icon_name("application-x-executable-symbolic"),
        };
        image.set_pixel_size(32);
        row.add_prefix(&image);
        let name = app.name.to_lowercase();
        let (command_row, picked, app) = (command_row.clone(), picked.clone(), app.clone());
        row.connect_activated(move |_| {
            let text = app.command.as_ref().map(Command::text).unwrap_or_default();
            picked.replace(Some(app.clone()));
            command_row.set_text(&text);
        });
        list.add(&row);
        rows.borrow_mut().push((row, name));
    }
    {
        let rows = rows.clone();
        search.connect_changed(move |search| {
            let query = search.text().to_lowercase();
            for (row, name) in rows.borrow().iter() {
                row.set_visible(name.contains(query.trim()));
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
        add.connect_clicked(move |_| {
            let (Some(view), Some(dialog)) = (weak.upgrade(), dialog_weak.upgrade()) else {
                return;
            };
            let Some(pasted) = read_pasted(&command_row.text()) else {
                return;
            };
            let kind = Kind::ALL[kind_row.selected() as usize];
            let picked = picked.borrow().clone();
            match add_entry(&view, kind, pasted.command, picked) {
                Ok(()) => {
                    dialog.close();
                }
                Err(err) => view.ctx.toast(&err),
            }
        });
    }
    dialog.present(Some(parent));
}

fn add_entry(
    view: &Rc<View>,
    kind: Kind,
    command: Command,
    picked: Option<App>,
) -> Result<(), String> {
    match kind.node() {
        Some(_) => {
            // A Bento kind follows the command: words run as they are, a line through `sh`.
            let node = command.bento_kind().node().expect("a Bento kind");
            let args = command.args();
            let main = view.ctx.store.config_path().to_owned();
            view.edit(&main, "add", move |doc| doc.add_top_level(node, args));
            Ok(())
        }
        None => {
            let dir = autostart_dir();
            std::fs::create_dir_all(&dir)
                .map_err(|err| format!("Couldn't make {}: {err}", dir.display()))?;
            // A picked app's own file, so it keeps its name, icon and translations.
            let source = picked
                .as_ref()
                .and_then(|app| Some((app.id.clone()?, desktop_file(app.id.as_deref()?)?)));
            match source {
                Some((id, source)) => {
                    std::fs::copy(&source, dir.join(&id))
                        .map_err(|err| format!("Couldn't copy {}: {err}", source.display()))?;
                }
                None => {
                    let name = match &command {
                        Command::Words(words) => Path::new(&words[0])
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| words[0].clone()),
                        Command::Line(_) => String::from("startup"),
                    };
                    let path = free_path(&dir, &name);
                    let text = format!(
                        "[Desktop Entry]\nType=Application\nName={name}\nExec={}\n",
                        command.exec()
                    );
                    std::fs::write(&path, text)
                        .map_err(|err| format!("Couldn't write {}: {err}", path.display()))?;
                }
            }
            refresh(view);
            Ok(())
        }
    }
}

/// A `.desktop` file name in `dir` for `name` that isn't taken.
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let stem: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let stem = if stem.is_empty() {
        String::from("startup")
    } else {
        stem
    };
    let mut path = dir.join(format!("{stem}.desktop"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.desktop"));
        n += 1;
    }
    path
}

/// Whether `name` can be an environment variable's name.
fn variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn environment_group(view: &Rc<View>) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder()
        .title("Environment")
        .description("Variables set for everything bento starts.")
        .build();
    view.ctx.anchor("startup.environment", &group);

    let variables = view.ctx.store.config().environment.0.clone();
    for variable in variables {
        let name = variable.name.clone();
        let remove = remove_button("Remove");
        let row: adw::PreferencesRow = match &variable.value {
            Some(value) => {
                let row = adw::EntryRow::builder()
                    .use_markup(false)
                    .title(&name)
                    .text(value)
                    .show_apply_button(true)
                    .build();
                let weak = Rc::downgrade(view);
                let name = name.clone();
                row.connect_apply(move |row| {
                    let Some(view) = weak.upgrade() else { return };
                    let (name, value) = (name.clone(), row.text().to_string());
                    let main = view.ctx.store.config_path().to_owned();
                    view.edit(&main, "environment", move |doc| {
                        doc.set(&["environment", &name], vec![Value::Str(value)])
                    });
                });
                row.add_suffix(&remove);
                row.upcast()
            }
            // `NAME null` takes a variable away from what bento starts.
            None => {
                let row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title(&name)
                    .subtitle("Unset")
                    .build();
                row.add_suffix(&remove);
                row.upcast()
            }
        };
        let weak = Rc::downgrade(view);
        remove.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            let name = name.clone();
            let main = view.ctx.store.config_path().to_owned();
            view.edit(&main, "environment", move |doc| {
                doc.remove(&["environment", &name]);
            });
        });
        group.add(&row);
    }

    let add = adw::ButtonRow::builder()
        .title("Add Variable…")
        .start_icon_name("list-add-symbolic")
        .build();
    let weak = Rc::downgrade(view);
    add.connect_activated(move |row| {
        if let Some(view) = weak.upgrade() {
            variable_dialog(&view, row);
        }
    });
    group.add(&add);
    group.upcast()
}

fn variable_dialog(view: &Rc<View>, parent: &impl IsA<gtk::Widget>) {
    let name = adw::EntryRow::builder().title("Name").build();
    let value = adw::EntryRow::builder().title("Value").build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&name);
    list.append(&value);

    let dialog = adw::AlertDialog::builder()
        .heading("Add Variable")
        .extra_child(&list)
        .close_response("cancel")
        .default_response("add")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("add", "Add");
    dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("add", false);
    {
        let dialog = dialog.downgrade();
        name.connect_changed(move |name| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.set_response_enabled("add", variable_name(name.text().trim()));
            }
        });
    }
    let weak = Rc::downgrade(view);
    dialog.connect_response(Some("add"), move |_, _| {
        let Some(view) = weak.upgrade() else { return };
        let (name, value) = (name.text().trim().to_owned(), value.text().to_string());
        let main = view.ctx.store.config_path().to_owned();
        view.edit(&main, "environment", move |doc| {
            doc.set(&["environment", &name], vec![Value::Str(value)])
        });
    });
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Command {
        Command::Words(words.iter().map(|w| (*w).to_owned()).collect())
    }

    #[test]
    fn a_pasted_line_is_read_for_what_it_runs_and_its_kind() {
        // Noctalia's docs for niri.
        assert_eq!(
            read_pasted("spawn-at-startup \"qs\" \"-c\" \"noctalia-shell\""),
            Some(Pasted {
                command: words(&["qs", "-c", "noctalia-shell"]),
                kind: Some(Kind::Bento),
                from: Some("a niri or bento config"),
            })
        );
        assert_eq!(
            read_pasted("  spawn-sh-at-startup \"swaybg -i ~/bg.png\"\n"),
            Some(Pasted {
                command: Command::Line(String::from("swaybg -i ~/bg.png")),
                kind: Some(Kind::BentoShell),
                from: Some("a niri or bento config"),
            })
        );
        // Hyprland's, which run through a shell there, so one that needs it stays a line.
        assert_eq!(
            read_pasted("exec-once = waybar & hyprpaper"),
            Some(Pasted {
                command: Command::Line(String::from("waybar & hyprpaper")),
                kind: Some(Kind::BentoShell),
                from: Some("a Hyprland config"),
            })
        );
        assert_eq!(
            read_pasted("exec --no-startup-id nm-applet --indicator"),
            Some(Pasted {
                command: words(&["nm-applet", "--indicator"]),
                kind: Some(Kind::Bento),
                from: Some("a Sway or i3 config"),
            })
        );
        // A comment above it is skipped.
        assert_eq!(
            read_pasted("// Start the shell.\nspawn-at-startup \"dms\" \"run\"").map(|p| p.command),
            Some(words(&["dms", "run"]))
        );
        // A command says nothing of its kind.
        assert_eq!(
            read_pasted("steam -silent"),
            Some(Pasted {
                command: words(&["steam", "-silent"]),
                kind: None,
                from: None,
            })
        );
        assert_eq!(read_pasted("   \n"), None);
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
    fn a_desktop_files_exec_is_quoted_the_way_the_spec_says() {
        assert_eq!(
            words(&["qs", "-c", "noctalia-shell"]).exec(),
            "qs -c noctalia-shell"
        );
        assert_eq!(words(&["app", "a b", "100%"]).exec(), "app \"a b\" 100%%");
        assert_eq!(
            Command::Line(String::from("echo \"$HOME\"")).exec(),
            "sh -c \"echo \\\"\\$HOME\\\"\""
        );
        assert_eq!(
            without_field_codes("firefox %u --new %%x"),
            "firefox --new %x"
        );
    }
}
