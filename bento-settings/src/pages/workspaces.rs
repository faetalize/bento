//! Named Workspaces: workspaces that always exist under their names, at the top of their monitor
//! in the config's order. Binds and window rules can name them.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use niri_config::OutputName;
use niri_ipc::{LayoutEngineAction, LayoutEngineActionArgType};

use crate::kdl::{Document, Value};
use crate::model::Category;
use crate::page::{self, PageContext};
use crate::store::File;

pub fn category() -> Category {
    Category::custom("workspaces", "Named Workspaces", build)
        .icon("ph-browsers-symbolic")
        .keywords(&["virtual desktops", "spaces", "open on output"])
        .search_item(
            "workspaces.list",
            "Named Workspaces",
            &[
                "virtual desktops",
                "spaces",
                "open on output",
                "monitor",
                "rename",
            ],
        )
}

struct View {
    ctx: PageContext,
    group: adw::PreferencesGroup,
    /// Kept across refreshes, so what's being typed stays.
    add: adw::EntryRow,
    rows: RefCell<Vec<adw::ExpanderRow>>,
    /// The workspaces whose rows are open, by their names in lowercase.
    expanded: RefCell<HashSet<String>>,
    /// Numbers moves, so a second one before the first is saved doesn't replace it.
    moves: Cell<u32>,
}

/// A named workspace as the config has it.
#[derive(Clone)]
struct Named {
    name: String,
    /// The monitors it opens on, the first one connected: none is the current monitor.
    outputs: Vec<String>,
    /// The file it's in.
    file: PathBuf,
}

/// A connected monitor.
struct Monitor {
    title: String,
    name: OutputName,
    /// What `open-on-output` names it by: its make, model and serial, or its connector when
    /// another monitor shares those.
    arg: String,
}

fn build(ctx: &PageContext) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder()
        .description(
            "Workspaces that are always there, at the top of their monitor. Each opens on the \
             first of its monitors that's connected, or on the current monitor. Binds and \
             window rules can name them.",
        )
        .build();
    ctx.anchor("workspaces.list", &group);
    let add = adw::EntryRow::builder()
        .title("Add Workspace")
        .show_apply_button(true)
        .build();
    let view = Rc::new(View {
        ctx: ctx.clone(),
        group,
        add,
        rows: RefCell::default(),
        expanded: RefCell::default(),
        moves: Cell::new(0),
    });
    {
        let weak = Rc::downgrade(&view);
        view.add.connect_apply(move |entry| {
            if let Some(view) = weak.upgrade() {
                add_workspace(&view, entry.text().trim());
            }
        });
    }
    refresh(&view);
    {
        let weak = Rc::downgrade(&view);
        ctx.store.subscribe(move || {
            if let Some(view) = weak.upgrade() {
                if view.group.is_mapped() {
                    refresh(&view);
                }
            }
        });
    }
    // Monitors come and go while the page is away.
    {
        let weak = Rc::downgrade(&view);
        view.group.connect_map(move |_| {
            if let Some(view) = weak.upgrade() {
                refresh(&view);
            }
        });
    }
    let group = view.group.clone();
    page::keep_alive(&group, view);
    group.upcast()
}

fn refresh(view: &Rc<View>) {
    for row in view.rows.take() {
        view.group.remove(&row);
    }
    let typing = page::typing_in(&view.add);
    view.group.remove(&view.add);

    let monitors = monitors();
    let list = named(view);
    let mut rows = Vec::new();
    for at in 0..list.len() {
        let row = workspace_row(view, &list, at, &monitors);
        view.group.add(&row);
        rows.push(row);
    }
    view.rows.replace(rows);

    view.group.add(&view.add);
    if typing {
        view.add.grab_focus();
    }
}

/// The config's named workspaces, in order, each with the file it's in.
fn named(view: &View) -> Vec<Named> {
    let main = view.ctx.store.config_path().to_owned();
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    crate::includes::walk(&main, &mut |file, node, args| {
        if let (true, Some(Value::Str(name))) = (node == "workspace", args.first()) {
            files.push((name.to_lowercase(), file.to_owned()));
        }
        false
    });
    let config = view.ctx.store.config();
    config
        .workspaces
        .iter()
        .map(|ws| {
            let name = ws.name.0.clone();
            let file = files
                .iter()
                .find(|(other, _)| *other == name.to_lowercase())
                .map_or_else(|| main.clone(), |(_, file)| file.clone());
            Named {
                name,
                outputs: ws.open_on_output.clone(),
                file,
            }
        })
        .collect()
}

/// The connected monitors, as the Displays page names them.
fn monitors() -> Vec<Monitor> {
    let connected = crate::ipc::monitors().unwrap_or_default();
    let names: Vec<OutputName> = connected
        .iter()
        .map(|m| super::displays::output_name(&m.name, &m.make, &m.model, m.serial.clone()))
        .collect();
    connected
        .iter()
        .zip(&names)
        .map(|(m, name)| {
            let described = name.format_make_model_serial_or_connector();
            let shared = names
                .iter()
                .filter(|other| other.format_make_model_serial_or_connector() == described)
                .count()
                > 1;
            Monitor {
                title: super::displays::title(&m.name, &m.make, &m.model),
                name: name.clone(),
                arg: if shared { m.name.clone() } else { described },
            }
        })
        .collect()
}

/// What an `open-on-output` shows as: the monitor it names, or the name itself for one that
/// isn't connected.
fn output_title(output: &str, monitors: &[Monitor]) -> (String, bool) {
    match monitors.iter().find(|m| m.name.matches(output)) {
        Some(monitor) => (monitor.title.clone(), true),
        None => (output.to_owned(), false),
    }
}

/// A workspace's row: its name and its monitors, which it opens to show, with a menu to rename,
/// move or remove it.
fn workspace_row(
    view: &Rc<View>,
    list: &[Named],
    at: usize,
    monitors: &[Monitor],
) -> adw::ExpanderRow {
    let named = &list[at];
    let titles: Vec<String> = named
        .outputs
        .iter()
        .map(|output| output_title(output, monitors).0)
        .collect();
    let subtitle = if titles.is_empty() {
        String::from("Current monitor")
    } else {
        titles.join(", then ")
    };
    let key = named.name.to_lowercase();
    // Names are plain text, not markup.
    let row = adw::ExpanderRow::builder()
        .use_markup(false)
        .title(&named.name)
        .subtitle(&subtitle)
        .subtitle_lines(1)
        .expanded(view.expanded.borrow().contains(&key))
        .build();
    {
        let weak = Rc::downgrade(view);
        row.connect_expanded_notify(move |row| {
            if let Some(view) = weak.upgrade() {
                let mut expanded = view.expanded.borrow_mut();
                if row.is_expanded() {
                    expanded.insert(key.clone());
                } else {
                    expanded.remove(&key);
                }
            }
        });
    }

    // Moves go within the file it's in, past the workspace next to it there.
    let same_file = |other: Option<&Named>| other.is_some_and(|other| other.file == named.file);
    let can_move_up = same_file(at.checked_sub(1).and_then(|i| list.get(i)));
    let can_move_down = same_file(list.get(at + 1));
    row.insert_action_group(
        "ws",
        Some(&actions(view, named, can_move_up, can_move_down)),
    );

    let menu = gio::Menu::new();
    menu.append(Some("Rename…"), Some("ws.rename"));
    let moves = gio::Menu::new();
    moves.append(Some("Move Up"), Some("ws.move-up"));
    moves.append(Some("Move Down"), Some("ws.move-down"));
    menu.append_section(None, &moves);
    let remove = gio::Menu::new();
    remove.append(Some("Remove"), Some("ws.remove"));
    menu.append_section(None, &remove);
    row.add_suffix(&menu_button(&menu));

    for (index, output) in named.outputs.iter().enumerate() {
        let (title, connected) = output_title(output, monitors);
        let monitor = adw::ActionRow::builder()
            .use_markup(false)
            .title(&title)
            .build();
        if !connected {
            monitor.set_subtitle("Not connected");
        }
        let index = index as u32;
        let menu = gio::Menu::new();
        let moves = gio::Menu::new();
        if index > 0 {
            moves.append_item(&item("Move Up", "ws.monitor-up", index));
        }
        if (index as usize) < named.outputs.len() - 1 {
            moves.append_item(&item("Move Down", "ws.monitor-down", index));
        }
        menu.append_section(None, &moves);
        let remove = gio::Menu::new();
        remove.append_item(&item("Remove", "ws.monitor-remove", index));
        menu.append_section(None, &remove);
        monitor.add_suffix(&menu_button(&menu));
        row.add_row(&monitor);
    }

    // The connected monitors it doesn't open on yet.
    let left: Vec<&Monitor> = monitors
        .iter()
        .filter(|m| !named.outputs.iter().any(|output| m.name.matches(output)))
        .collect();
    if !left.is_empty() {
        let menu = gio::Menu::new();
        for monitor in left {
            let item = gio::MenuItem::new(Some(&monitor.title), None);
            item.set_action_and_target_value(
                Some("ws.add-monitor"),
                Some(&monitor.arg.to_variant()),
            );
            menu.append_item(&item);
        }
        let button = gtk::MenuButton::builder()
            .icon_name("list-add-symbolic")
            .menu_model(&menu)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let add = adw::ActionRow::builder().title("Add Monitor").build();
        add.add_suffix(&button);
        add.set_activatable_widget(Some(&button));
        row.add_row(&add);
    }

    row
}

fn menu_button(menu: &gio::Menu) -> gtk::MenuButton {
    gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .tooltip_text("More")
        .menu_model(menu)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build()
}

fn item(label: &str, action: &str, index: u32) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&index.to_variant()));
    item
}

/// What one of a workspace's menu items does, with its target.
type Handler = Box<dyn Fn(&Rc<View>, Option<&glib::Variant>)>;

/// A change to a workspace's list of monitors, at an index.
type Change = fn(&mut Vec<String>, usize);

/// What a workspace's menus do.
fn actions(
    view: &Rc<View>,
    named: &Named,
    can_move_up: bool,
    can_move_down: bool,
) -> gio::SimpleActionGroup {
    let group = gio::SimpleActionGroup::new();
    let add = |name: &str, param: Option<&glib::VariantTy>, f: Handler| {
        let action = gio::SimpleAction::new(name, param);
        let weak = Rc::downgrade(view);
        action.connect_activate(move |_, param| {
            if let Some(view) = weak.upgrade() {
                f(&view, param);
            }
        });
        group.add_action(&action);
        action
    };

    let one = named.clone();
    add(
        "rename",
        None,
        Box::new(move |view, _| {
            if let Some(row) = view
                .rows
                .borrow()
                .iter()
                .find(|row| row.title() == one.name)
            {
                rename_dialog(view, row, &one);
            }
        }),
    );
    for (name, up, enabled) in [
        ("move-up", true, can_move_up),
        ("move-down", false, can_move_down),
    ] {
        let one = named.clone();
        add(
            name,
            None,
            Box::new(move |view, _| move_workspace(view, &one, up)),
        )
        .set_enabled(enabled);
    }
    let one = named.clone();
    add(
        "remove",
        None,
        Box::new(move |view, _| remove_workspace(view, &one)),
    );

    let one = named.clone();
    add(
        "add-monitor",
        Some(glib::VariantTy::STRING),
        Box::new(move |view, param| {
            if let Some(output) = param.and_then(|p| p.get::<String>()) {
                let mut outputs = one.outputs.clone();
                outputs.push(output);
                set_outputs(view, &one, outputs);
            }
        }),
    );
    // Each changes the list of monitors at an index.
    let changes: [(&str, Change); 3] = [
        ("monitor-up", |outputs, i| {
            if i > 0 {
                outputs.swap(i - 1, i);
            }
        }),
        ("monitor-down", |outputs, i| {
            if i + 1 < outputs.len() {
                outputs.swap(i, i + 1);
            }
        }),
        ("monitor-remove", |outputs, i| {
            outputs.remove(i);
        }),
    ];
    for (name, change) in changes {
        let one = named.clone();
        add(
            name,
            Some(glib::VariantTy::UINT32),
            Box::new(move |view, param| {
                let Some(index) = param.and_then(|p| p.get::<u32>()) else {
                    return;
                };
                let mut outputs = one.outputs.clone();
                if (index as usize) < outputs.len() {
                    change(&mut outputs, index as usize);
                    set_outputs(view, &one, outputs);
                }
            }),
        );
    }
    group
}

/// Whether `name` is taken by a workspace other than `except`, the way bento compares names.
fn taken(view: &View, name: &str, except: Option<&str>) -> bool {
    view.ctx.store.config().workspaces.iter().any(|ws| {
        ws.name.0.eq_ignore_ascii_case(name)
            && !except.is_some_and(|except| ws.name.0.eq_ignore_ascii_case(except))
    })
}

fn add_workspace(view: &Rc<View>, name: &str) {
    if name.is_empty() {
        return;
    }
    if taken(view, name, None) {
        view.ctx
            .toast(&format!("There's already a workspace called “{name}”"));
        return;
    }
    view.add.set_text("");
    // After the last one, in its file.
    let main = view.ctx.store.config_path().to_owned();
    let file = named(view).last().map_or(main, |last| last.file.clone());
    let name = name.to_owned();
    edit_in(view, &file, &format!("workspace.{name}"), move |doc| {
        doc.add_top_level("workspace", vec![Value::Str(name)]);
    });
}

fn remove_workspace(view: &Rc<View>, named: &Named) {
    let name = named.name.clone();
    edit_in(
        view,
        &named.file,
        &format!("workspace.{name}"),
        move |doc| {
            doc.remove_top_level("workspace", &[Value::Str(name)]);
        },
    );
}

fn move_workspace(view: &Rc<View>, named: &Named, up: bool) {
    let count = view.moves.get() + 1;
    view.moves.set(count);
    let name = named.name.clone();
    let key = format!("workspace.{name}.move.{count}");
    edit_in(view, &named.file, &key, move |doc| {
        doc.swap_named("workspace", |arg| arg.eq_ignore_ascii_case(&name), up);
    });
}

/// Sets the monitors the workspace opens on, in order: none is the current monitor.
fn set_outputs(view: &Rc<View>, named: &Named, outputs: Vec<String>) {
    let name = named.name.clone();
    let key = format!("workspace.{name}.output");
    edit_in(view, &named.file, &key, move |doc| {
        doc.edit_named_node(
            "workspace",
            |arg| arg.eq_ignore_ascii_case(&name),
            &name,
            |block| {
                let written: Vec<Vec<Value>> = block
                    .top_level()
                    .into_iter()
                    .filter(|(node, _)| node == "open-on-output")
                    .map(|(_, args)| args)
                    .collect();
                for args in written {
                    block.remove_top_level("open-on-output", &args);
                }
                for output in outputs {
                    block.add_top_level("open-on-output", vec![Value::Str(output)]);
                }
            },
        );
    });
}

fn rename_dialog(view: &Rc<View>, parent: &impl IsA<gtk::Widget>, named: &Named) {
    let dialog = adw::AlertDialog::builder()
        .heading("Rename Workspace")
        .body("Binds and window rules that name it are changed too.")
        .close_response("cancel")
        .default_response("rename")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("rename", "Rename")]);
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    let entry = gtk::Entry::builder()
        .text(&named.name)
        .activates_default(true)
        .build();
    dialog.set_extra_child(Some(&entry));

    let valid = {
        let (weak, old) = (Rc::downgrade(view), named.name.clone());
        move |text: &str| {
            let text = text.trim();
            let Some(view) = weak.upgrade() else {
                return false;
            };
            !text.is_empty() && text != old && !taken(&view, text, Some(&old))
        }
    };
    dialog.set_response_enabled("rename", false);
    {
        let dialog = dialog.clone();
        entry.connect_changed(move |entry| {
            dialog.set_response_enabled("rename", valid(&entry.text()));
        });
    }
    {
        let (weak, named) = (Rc::downgrade(view), named.clone());
        dialog.connect_response(Some("rename"), move |_, _| {
            if let Some(view) = weak.upgrade() {
                rename(&view, &named, entry.text().trim());
            }
        });
    }
    dialog.present(Some(parent));
}

/// Renames the workspace everywhere it's named: its own line, the engine's settings for it, the
/// window rules that open windows on it, and the binds that take it, in the config and the files
/// it includes, the engine's file and the shell's. The running workspace is renamed first, so it
/// keeps its windows when the config without the old name loads.
fn rename(view: &Rc<View>, named: &Named, new: &str) {
    let old = named.name.clone();
    if let Some(running) = crate::ipc::workspaces()
        .unwrap_or_default()
        .into_iter()
        .find(|ws| {
            ws.name
                .as_ref()
                .is_some_and(|name| name.eq_ignore_ascii_case(&old))
        })
    {
        if let Err(err) = crate::ipc::name_workspace(running.id, new) {
            view.ctx.toast(&err);
        }
    }

    {
        let mut expanded = view.expanded.borrow_mut();
        if expanded.remove(&old.to_lowercase()) {
            expanded.insert(new.to_lowercase());
        }
    }

    let places = workspace_args();
    let store = &view.ctx.store;
    let main = store.config_path().to_owned();
    let mut files: Vec<File> = vec![File::Main];
    crate::includes::walk(&main, &mut |file, _, _| {
        let file = File::Included(file.to_owned());
        if file != File::Included(main.clone()) && !files.contains(&file) {
            files.push(file);
        }
        false
    });
    if store.engine_path().is_some_and(|path| path.exists()) {
        files.push(File::Engine);
    }
    if store.shell_path().is_some_and(|path| path.exists()) {
        files.push(File::ShellSettings);
    }
    let key = format!("workspace.{old}.rename");
    for file in files {
        let (places, old, new) = (places.clone(), old.clone(), new.to_owned());
        store.edit_in(file, &key, move |doc| {
            rename_in(doc, &places, &old, &new);
        });
    }
}

/// Renames the workspace `old` to `new` wherever `doc` names it. `places` says where each action
/// that takes a workspace has it among its arguments.
fn rename_in(doc: &mut Document, places: &HashMap<String, Vec<usize>>, old: &str, new: &str) {
    doc.replace_args(|path, index, value| {
        let Value::Str(value) = value else {
            return None;
        };
        let named = match path {
            // The workspace itself, and the engine's settings for it.
            ["workspace"] => index == 0,
            ["window-rule", "open-on-workspace"] => index == 0,
            // A bind's action, or an unbind's, wherever its `binds {}` is.
            [.., "binds", _, action] => places
                .get(*action)
                .is_some_and(|places| places.contains(&index)),
            _ => false,
        };
        (named && value.eq_ignore_ascii_case(old)).then(|| Value::Str(new.to_owned()))
    });
}

/// Where each action that takes a workspace has it among its arguments, for bento's own actions,
/// the running engine's and the shell's.
fn workspace_args() -> HashMap<String, Vec<usize>> {
    let mut actions = niri_config::actions::native_actions();
    if let Ok(engine) = crate::ipc::layout_engine() {
        actions.extend(engine.actions);
    }
    if let Ok(shell) = crate::ipc::shell() {
        actions.extend(shell.actions.into_iter().map(|a| a.action));
    }
    places(actions)
}

/// Where each of `actions` that takes a workspace has it among its arguments.
fn places(actions: Vec<LayoutEngineAction>) -> HashMap<String, Vec<usize>> {
    actions
        .into_iter()
        .filter_map(|action| {
            let places: Vec<usize> = action
                .args
                .iter()
                .filter(|arg| !arg.property)
                .enumerate()
                .filter(|(_, arg)| arg.r#type == Some(LayoutEngineActionArgType::Workspace))
                .map(|(place, _)| place)
                .collect();
            (!places.is_empty()).then_some((action.name, places))
        })
        .collect()
}

/// Changes `file`, the config or a file it includes.
fn edit_in(
    view: &Rc<View>,
    file: &Path,
    key: &str,
    f: impl FnOnce(&mut Document) + Send + 'static,
) {
    let store = &view.ctx.store;
    if file == store.config_path() {
        store.edit(key, f);
    } else {
        store.edit_in(File::Included(file.to_owned()), key, f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rename_reaches_wherever_the_workspace_is_named() {
        let text = "\
workspace \"chat\" {
    open-on-output \"DP-1\"
}
window-rule {
    match app-id=\"chat\"
    open-on-workspace \"Chat\"
}
binds {
    Mod+C { focus-workspace \"chat\"; }
    Mod+Shift+C { move-window-to-workspace \"chat\" focus=false; }
    Mod+T { spawn \"chat\"; }
    unbind { focus-workspace \"chat\"; }
}
taskbar {
    binds {
        Mod+X { move-column-to-workspace \"chat\"; }
    }
}
";
        let mut places = places(niri_config::actions::native_actions());
        places.insert(String::from("move-column-to-workspace"), vec![0]);
        let mut doc = Document::parse(text.to_owned()).unwrap();
        rename_in(&mut doc, &places, "chat", "talk");
        assert_eq!(
            doc.text(),
            "\
workspace \"talk\" {
    open-on-output \"DP-1\"
}
window-rule {
    match app-id=\"chat\"
    open-on-workspace \"talk\"
}
binds {
    Mod+C { focus-workspace \"talk\"; }
    Mod+Shift+C { move-window-to-workspace \"talk\" focus=false; }
    Mod+T { spawn \"chat\"; }
    unbind { focus-workspace \"talk\"; }
}
taskbar {
    binds {
        Mod+X { move-column-to-workspace \"talk\"; }
    }
}
"
        );
    }
}
