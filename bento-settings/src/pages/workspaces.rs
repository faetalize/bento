//! Named Workspaces: workspaces that always exist under their names, at the top of their monitor
//! in the config's order. Binds and window rules can name them.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use niri_config::OutputName;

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
            &["virtual desktops", "spaces", "open on output", "monitor"],
        )
}

struct View {
    ctx: PageContext,
    group: adw::PreferencesGroup,
    /// Kept across refreshes, so what's being typed stays.
    add: adw::EntryRow,
    rows: RefCell<Vec<adw::ComboRow>>,
}

/// A monitor a workspace can open on.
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
            "Workspaces that are always there, at the top of their monitor. Binds and window \
             rules can name them.",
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
    let workspaces: Vec<(String, Vec<String>)> = view
        .ctx
        .store
        .config()
        .workspaces
        .iter()
        .map(|ws| (ws.name.0.clone(), ws.open_on_output.clone()))
        .collect();
    let mut rows = Vec::new();
    for (name, outputs) in workspaces {
        let row = workspace_row(view, &name, &outputs, &monitors);
        view.group.add(&row);
        rows.push(row);
    }
    view.rows.replace(rows);

    view.group.add(&view.add);
    if typing {
        view.add.grab_focus();
    }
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

/// A workspace's row: its name, the monitor it opens on, and a button to remove it.
fn workspace_row(
    view: &Rc<View>,
    name: &str,
    outputs: &[String],
    monitors: &[Monitor],
) -> adw::ComboRow {
    // Each choice and what it writes: none opens it on the current monitor.
    let mut choices: Vec<(String, Option<String>)> = vec![(String::from("Current Monitor"), None)];
    choices.extend(
        monitors
            .iter()
            .map(|m| (m.title.clone(), Some(m.arg.clone()))),
    );
    // The first that's connected is where it opens, as bento picks.
    let named = outputs
        .iter()
        .find_map(|output| monitors.iter().position(|m| m.name.matches(output)));
    let selected = match (named, outputs.first()) {
        (Some(idx), _) => idx + 1,
        (None, None) => 0,
        // A monitor that isn't connected: kept as written.
        (None, Some(output)) => {
            choices.push((format!("{output} (not connected)"), Some(output.clone())));
            choices.len() - 1
        }
    };

    let labels: Vec<&str> = choices.iter().map(|(label, _)| label.as_str()).collect();
    let row = adw::ComboRow::builder()
        .use_markup(false)
        .title(name)
        .model(&gtk::StringList::new(&labels))
        .selected(selected as u32)
        .build();
    {
        let weak = Rc::downgrade(view);
        let name = name.to_owned();
        row.connect_selected_notify(move |row| {
            let Some(view) = weak.upgrade() else { return };
            let Some((_, output)) = choices.get(row.selected() as usize) else {
                return;
            };
            set_output(&view, &name, output.clone());
        });
    }

    let remove = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Remove")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    {
        let weak = Rc::downgrade(view);
        let name = name.to_owned();
        remove.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                let key = format!("workspace.{name}");
                let written = name.clone();
                edit(&view, Some(&name), &key, move |doc| {
                    doc.remove_top_level("workspace", &[Value::Str(written)]);
                });
            }
        });
    }
    row.add_suffix(&remove);
    row
}

fn add_workspace(view: &Rc<View>, name: &str) {
    if name.is_empty() {
        return;
    }
    let taken = view
        .ctx
        .store
        .config()
        .workspaces
        .iter()
        .any(|ws| ws.name.0.eq_ignore_ascii_case(name));
    if taken {
        view.ctx
            .toast(&format!("There's already a workspace called “{name}”"));
        return;
    }
    view.add.set_text("");
    let key = format!("workspace.{name}");
    let name = name.to_owned();
    edit(view, None, &key, move |doc| {
        doc.add_top_level("workspace", vec![Value::Str(name)]);
    });
}

/// Sets the monitor the workspace `name` opens on, or the current one for none.
fn set_output(view: &Rc<View>, name: &str, output: Option<String>) {
    let key = format!("workspace.{name}.output");
    let owned = name.to_owned();
    edit(view, Some(name), &key, move |doc| {
        doc.edit_named_node(
            "workspace",
            |arg| arg.eq_ignore_ascii_case(&owned),
            &owned,
            |block| {
                block.remove(&["open-on-output"]);
                if let Some(output) = output {
                    block.set(&["open-on-output"], vec![Value::Str(output)]);
                }
            },
        );
    });
}

/// Changes the file with the workspace `name`, or for a new one the file with the last
/// workspace, so it's added after the others: the config itself if no file has one.
fn edit(
    view: &Rc<View>,
    name: Option<&str>,
    key: &str,
    f: impl FnOnce(&mut Document) + Send + 'static,
) {
    let main = view.ctx.store.config_path().to_owned();
    match workspace_file(&main, name) {
        file if file == main => view.ctx.store.edit(key, f),
        file => view.ctx.store.edit_in(File::Included(file), key, f),
    }
}

fn workspace_file(main: &Path, name: Option<&str>) -> PathBuf {
    let mut found = None;
    crate::includes::walk(main, &mut |file, node, args| {
        if node == "workspace" {
            let named = match (name, args.first()) {
                (Some(name), Some(Value::Str(arg))) => arg.eq_ignore_ascii_case(name),
                (Some(_), _) => false,
                (None, _) => true,
            };
            if named {
                found = Some(file.to_owned());
                // The workspace bento uses is the first with its name; a new one goes after the
                // last.
                return name.is_some();
            }
        }
        false
    });
    found.unwrap_or_else(|| main.to_owned())
}
