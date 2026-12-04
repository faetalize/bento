//! Where the running shell shows each module's component: on which monitors, or not at all. bento
//! says which components the shell places, and whether each is on a monitor; what's set for each is
//! the shell's `placed` setting, records in its block of the settings file, which this reads and
//! writes whole. One left as it shows by default, everywhere, stays out of the file; one the file
//! names that the shell doesn't place now is listed too, to stay reachable.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use bento_ipc::{Monitor, Shell, ShellComponent, ShellSource};
use niri_config::TilingOption;

use crate::kdl::{Child, Value};
use crate::page::PageContext;
use crate::store::File;

/// What the settings file says for one component.
#[derive(Debug, Clone, PartialEq)]
struct Placement {
    name: String,
    /// The monitors it shows on, all of them when it names none.
    monitors: Vec<String>,
    shown: bool,
}

impl Placement {
    fn everywhere(name: &str) -> Self {
        Self {
            name: String::from(name),
            monitors: Vec::new(),
            shown: true,
        }
    }

    fn is_default(&self) -> bool {
        self.shown && self.monitors.is_empty()
    }
}

/// The shell's block in its settings file: its file's name, as bento names modules.
fn block(shell: &Shell) -> String {
    match &shell.source {
        ShellSource::BuiltIn { name } => name.clone(),
        ShellSource::File { path } => Path::new(path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

/// The placements the settings file has for the shell's block, the last of a name counting.
fn read(ctx: &PageContext, block: &str) -> Result<Vec<Placement>, String> {
    let file = ctx
        .store
        .shell_settings_read()
        .map_err(|_| String::from("The shell's settings file has a mistake"))?;
    placements_in(&file, block)
}

/// The placements `file` has for `block`, or what's wrong with them when it has one this page
/// can't read. The page writes them back whole, so it then leaves them as they are rather than
/// lose that one.
fn placements_in(file: &niri_config::ShellSettings, block: &str) -> Result<Vec<Placement>, String> {
    let Some((_, values)) = file
        .of(block)
        .into_iter()
        .rev()
        .find(|(name, _)| name == "placed")
    else {
        return Ok(Vec::new());
    };
    let wrong = |what: &str| Err(format!("`{block}.placed` has {what}"));
    let mut placements: Vec<Placement> = Vec::new();
    for value in values {
        let TilingOption::Record(record) = value else {
            return wrong("a value that isn't a `component`");
        };
        if record.item != "component" {
            return wrong(&format!("`{}`, where it takes `component`s", record.item));
        }
        if let Some((field, _)) = record
            .fields
            .iter()
            .find(|(field, _)| !["name", "monitors", "shown"].contains(&field.as_str()))
        {
            return wrong(&format!(
                "a `component` with `{field}`, which it doesn't have"
            ));
        }
        let field = |name: &str| {
            record
                .fields
                .iter()
                .rev()
                .find(|(field, _)| field == name)
                .map(|(_, values)| values.clone())
        };
        let name = match field("name").as_deref() {
            Some([TilingOption::String(name)]) => name.clone(),
            _ => return wrong("a `component` without a `name`"),
        };
        let mut monitors = Vec::new();
        for value in field("monitors").unwrap_or_default() {
            match value {
                TilingOption::String(monitor) => monitors.push(monitor),
                _ => return wrong(&format!("monitors for {name} that aren't names")),
            }
        }
        let shown = match field("shown").as_deref() {
            None => true,
            Some([TilingOption::Bool(shown)]) => *shown,
            Some(_) => return wrong(&format!("a `shown` for {name} that isn't true or false")),
        };
        placements.retain(|p| p.name != name);
        placements.push(Placement {
            name,
            monitors,
            shown,
        });
    }
    Ok(placements)
}

/// Writes `placements` as the shell's `placed`, leaving out what's as it is by default.
fn write(ctx: &PageContext, block: &str, placements: &[Placement]) {
    let children = children(placements);
    let block = String::from(block);
    let key = format!("{block}.placed");
    ctx.store.edit_in(File::ShellSettings, &key, move |doc| {
        let path = [block.as_str(), "placed"];
        if children.is_empty() {
            doc.remove(&path);
        } else {
            doc.set_with_children(&path, Vec::new(), &children);
        }
    });
}

/// The children `placements` are written as: one `component` each that isn't as it is by
/// default, its name and whether it's shown as properties, and its monitors as a child.
fn children(placements: &[Placement]) -> Vec<Child> {
    placements
        .iter()
        .filter(|p| !p.is_default())
        .map(|p| {
            let mut properties = vec![(String::from("name"), Value::Str(p.name.clone()))];
            if !p.shown {
                properties.push((String::from("shown"), Value::Bool(false)));
            }
            let mut children = Vec::new();
            if !p.monitors.is_empty() {
                children.push(Child {
                    name: String::from("monitors"),
                    args: p.monitors.iter().cloned().map(Value::Str).collect(),
                    properties: Vec::new(),
                    children: Vec::new(),
                });
            }
            Child {
                name: String::from("component"),
                args: Vec::new(),
                properties,
                children,
            }
        })
        .collect()
}

/// A component's name as a title: `LoadoutPill` as "Loadout Pill".
fn title(component: &str) -> String {
    let name = component.rsplit('.').next().unwrap_or(component);
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if i > 0 && c.is_uppercase() {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Where it shows, in a few words.
fn summary(placement: &Placement) -> String {
    if !placement.shown {
        String::from("Hidden")
    } else if placement.monitors.is_empty() {
        String::from("All monitors")
    } else {
        placement.monitors.join(", ")
    }
}

/// The components to list, each with whether the shell places it now: those it does, then those
/// the file places that it doesn't, as when what holds one is hidden, for them to stay reachable.
fn listed(components: &[ShellComponent], placements: &[Placement]) -> Vec<(ShellComponent, bool)> {
    let mut listed: Vec<(ShellComponent, bool)> =
        components.iter().map(|c| (c.clone(), true)).collect();
    for placement in placements {
        if !components.iter().any(|c| c.name == placement.name) {
            let component = ShellComponent {
                name: placement.name.clone(),
                on_monitor: !placement.monitors.is_empty(),
            };
            listed.push((component, false));
        }
    }
    listed
}

/// Whether a component that's only shown or hidden here shows: one on a monitor shows only on
/// those it names, and so not when none of them is connected.
fn shows_here(placement: &Placement, on_monitor: bool, connected: &[String]) -> bool {
    placement.shown
        && (!on_monitor
            || placement.monitors.is_empty()
            || placement.monitors.iter().any(|m| connected.contains(m)))
}

/// A component that's only shown or hidden here, shown again: on the monitors connected too, when
/// it names none of them, keeping the ones it names.
fn shown_again(mut placement: Placement, on_monitor: bool, connected: &[String]) -> Placement {
    placement.shown = true;
    if !shows_here(&placement, on_monitor, connected) {
        placement.monitors.extend(connected.iter().cloned());
    }
    placement
}

/// The page's state: what the file has, which every row changes and writes back whole.
struct State {
    ctx: PageContext,
    block: String,
    placements: RefCell<Vec<Placement>>,
}

impl State {
    fn get(&self, name: &str) -> Placement {
        self.placements
            .borrow()
            .iter()
            .find(|p| p.name == name)
            .cloned()
            .unwrap_or_else(|| Placement::everywhere(name))
    }

    fn set(&self, placement: Placement) {
        let mut placements = self.placements.borrow_mut();
        match placements.iter_mut().find(|p| p.name == placement.name) {
            Some(old) => *old = placement,
            None => placements.push(placement),
        }
        write(&self.ctx, &self.block, &placements);
    }
}

/// The group that places the running shell's components, or none when bento says of none.
pub fn group(ctx: &PageContext, shell: &Shell) -> Option<adw::PreferencesGroup> {
    if shell.components.is_empty() {
        return None;
    }
    let block = block(shell);
    let read = read(ctx, &block);
    let state = Rc::new(State {
        ctx: ctx.clone(),
        placements: RefCell::new(read.clone().unwrap_or_default()),
        block,
    });
    let monitors = crate::ipc::monitors().unwrap_or_default();
    let connected: Vec<String> = monitors.iter().map(|m| m.name.clone()).collect();

    let description = match &read {
        Ok(_) => String::from(
            "Where this shell shows each of its parts. A hidden one is gone with what it opens, \
             but actions that show nothing, like loading a loadout, still work.",
        ),
        Err(problem) => format!("{problem}, so these stay as they are until it's fixed there."),
    };
    let group = adw::PreferencesGroup::builder()
        .title("Components")
        .description(description)
        .sensitive(read.is_ok())
        .build();
    let placements = state.placements.borrow().clone();
    for (component, now) in listed(&shell.components, &placements) {
        // Kept to monitors only where there's more than one to choose from.
        if now && component.on_monitor && monitors.len() > 1 {
            group.add(&monitors_row(&state, &component, &monitors));
        } else {
            group.add(&shown_row(&state, &component, now, &connected));
        }
    }
    Some(group)
}

/// A component that's only shown or hidden: on one monitor, or outside them, or one the shell
/// doesn't place now, as when what holds it is hidden.
fn shown_row(
    state: &Rc<State>,
    component: &ShellComponent,
    now: bool,
    connected: &[String],
) -> adw::SwitchRow {
    let on_monitor = component.on_monitor;
    let subtitle = if now {
        component.name.clone()
    } else {
        format!(
            "{}, not in the shell now: what holds it may be hidden",
            component.name
        )
    };
    let row = adw::SwitchRow::builder()
        .use_markup(false)
        .title(title(&component.name))
        .subtitle(subtitle)
        .active(shows_here(
            &state.get(&component.name),
            on_monitor,
            connected,
        ))
        .build();
    let state = Rc::clone(state);
    let name = component.name.clone();
    let connected = connected.to_vec();
    row.connect_active_notify(move |row| {
        let mut placement = state.get(&name);
        if row.is_active() {
            placement = shown_again(placement, on_monitor, &connected);
        } else {
            placement.shown = false;
        }
        state.set(placement);
    });
    row
}

/// A component on a monitor: shown or hidden, and the monitors it shows on.
fn monitors_row(
    state: &Rc<State>,
    component: &ShellComponent,
    monitors: &[Monitor],
) -> adw::ExpanderRow {
    let name = component.name.clone();
    let placement = state.get(&name);
    let row = adw::ExpanderRow::builder()
        .use_markup(false)
        .title(title(&name))
        .subtitle(summary(&placement))
        .show_enable_switch(true)
        .enable_expansion(placement.shown)
        .build();
    // Set while the rows show what was set, so that it isn't written again.
    let updating = Rc::new(Cell::new(false));
    let connected: Vec<String> = monitors.iter().map(|m| m.name.clone()).collect();

    let mut switches = Vec::new();
    for monitor in monitors {
        let detail = format!("{} {}", monitor.make, monitor.model);
        let switch = adw::SwitchRow::builder()
            .use_markup(false)
            .title(&monitor.name)
            .subtitle(detail.trim())
            .active(placement.monitors.is_empty() || placement.monitors.contains(&monitor.name))
            .build();
        row.add_row(&switch);
        switches.push(switch);
    }
    let switches = Rc::new(switches);

    {
        let (state, name, updating) = (Rc::clone(state), name.clone(), updating.clone());
        row.connect_enable_expansion_notify(move |row| {
            if updating.get() {
                return;
            }
            let mut placement = state.get(&name);
            placement.shown = row.enables_expansion();
            row.set_subtitle(&summary(&placement));
            state.set(placement);
        });
    }
    for switch in switches.iter() {
        let (state, name, updating) = (Rc::clone(state), name.clone(), updating.clone());
        let (row, switches, connected) = (row.clone(), Rc::clone(&switches), connected.clone());
        switch.connect_active_notify(move |_| {
            if updating.get() {
                return;
            }
            let mut placement = state.get(&name);
            let checked: Vec<String> = connected
                .iter()
                .zip(switches.iter())
                .filter(|(_, switch)| switch.is_active())
                .map(|(monitor, _)| monitor.clone())
                .collect();
            // Monitors it names that aren't connected now stay named.
            let away: Vec<String> = placement
                .monitors
                .iter()
                .filter(|m| !connected.contains(m))
                .cloned()
                .collect();
            if checked.is_empty() && away.is_empty() {
                // On no monitor is hidden; shown again, it's on all of them.
                placement.shown = false;
                placement.monitors.clear();
                updating.set(true);
                row.set_enable_expansion(false);
                for switch in switches.iter() {
                    switch.set_active(true);
                }
                updating.set(false);
            } else if checked.len() == connected.len() && away.is_empty() {
                placement.monitors.clear();
            } else {
                placement.monitors = checked.into_iter().chain(away).collect();
            }
            row.set_subtitle(&summary(&placement));
            state.set(placement);
        });
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_component_is_titled_by_its_name() {
        assert_eq!(title("loadouts.LoadoutPill"), "Loadout Pill");
        assert_eq!(title("workspaces.Minimap"), "Minimap");
        assert_eq!(title("control-center.StatusIsland"), "Status Island");
    }

    #[test]
    fn placements_read_back_as_they_were_written() {
        let placements = vec![
            Placement {
                name: String::from("loadouts.LoadoutPill"),
                monitors: vec![String::from("DP-3")],
                shown: true,
            },
            Placement {
                name: String::from("workspaces.Minimap"),
                monitors: Vec::new(),
                shown: false,
            },
        ];
        let mut doc = crate::kdl::Document::parse(String::from("unix {\n}\n")).unwrap();
        doc.set_with_children(&["unix", "placed"], Vec::new(), &children(&placements));
        let file = niri_config::ShellSettings::parse(doc.text()).unwrap();
        assert_eq!(placements_in(&file, "unix"), Ok(placements));

        // As it is by default, it isn't written.
        let everywhere = [Placement::everywhere("clock.ClockIsland")];
        assert!(children(&everywhere).is_empty());
    }

    #[test]
    fn placements_that_dont_all_read_are_left_as_they_are() {
        // A component without its name, which the page can't show, so it'd write the rest back
        // without it.
        let text =
            "unix {\n    placed {\n        component name=\"tray.Tray\" shown=false\n        \
                    component shown=false\n    }\n}\n";
        let file = niri_config::ShellSettings::parse(text).unwrap();
        assert!(placements_in(&file, "unix").is_err());
    }

    #[test]
    fn components_the_file_places_are_listed_though_the_shell_shows_them_not() {
        // The tray's in the status island, which is hidden, so the shell doesn't say of it.
        let shell = [ShellComponent {
            name: String::from("control-center.StatusIsland"),
            on_monitor: true,
        }];
        let mut island = Placement::everywhere("control-center.StatusIsland");
        island.shown = false;
        let mut tray = Placement::everywhere("tray.Tray");
        tray.shown = false;
        let names: Vec<(String, bool)> = listed(&shell, &[island, tray])
            .into_iter()
            .map(|(c, now)| (c.name, now))
            .collect();
        assert_eq!(
            names,
            [
                (String::from("control-center.StatusIsland"), true),
                (String::from("tray.Tray"), false),
            ]
        );
    }

    #[test]
    fn a_component_on_a_monitor_thats_gone_is_hidden_until_shown_here() {
        let connected = [String::from("eDP-1")];
        let mut pill = Placement::everywhere("loadouts.LoadoutPill");
        pill.monitors = vec![String::from("DP-3")];
        assert!(!shows_here(&pill, true, &connected));
        // Outside a monitor, monitors don't count.
        assert!(shows_here(&pill, false, &connected));

        // Shown here, it's on this monitor too, and on DP-3 still.
        pill.shown = false;
        let shown = shown_again(pill, true, &connected);
        assert!(shows_here(&shown, true, &connected));
        assert_eq!(shown.monitors, ["DP-3", "eDP-1"]);
    }

    #[test]
    fn a_placement_says_where_it_shows() {
        let mut placement = Placement::everywhere("loadouts.LoadoutPill");
        assert_eq!(summary(&placement), "All monitors");
        assert!(placement.is_default());
        placement.monitors = vec![String::from("DP-3")];
        assert_eq!(summary(&placement), "DP-3");
        placement.shown = false;
        assert_eq!(summary(&placement), "Hidden");
    }
}
