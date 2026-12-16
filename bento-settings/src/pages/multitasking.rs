//! How workspaces, the overview and moving between them behave. Switching between windows is the
//! engine's, which can put its own settings here.

use niri_config::{Config, WarpMouseToFocusMode};

use crate::kdl::{Document, Value};
use crate::model::{BoolStyle, Category, Group, Input, Setting};

pub fn category() -> Category {
    Category::settings("multitasking", "Multitasking")
        .icon("ph-cards-three-symbolic")
        .keywords(&["workspaces", "overview", "hot corners", "switching"])
        .group(
            Group::new("Overview")
                .setting(
                    Setting::number("Workspace Size", "overview.zoom", |c| c.overview.zoom)
                        .range(0.1, 0.75, 0.05)
                        .digits(2)
                        .slider()
                        .format(|x| format!("{:.0}%", x * 100.))
                        .keywords(&["zoom", "expose", "mission control", "scale"]),
                )
                .setting(
                    Setting::color("Backdrop", "overview.backdrop-color", |c| {
                        c.overview.backdrop_color
                    })
                    .keywords(&["expose", "background", "color"]),
                )
                .setting(workspace_shadow()),
        )
        .group(
            Group::new("Screen Edges")
                .setting(hot_corners())
                .setting(edge_switch()),
        )
        .group(
            Group::new("Workspaces")
                .setting(
                    Setting::switch(
                        "Empty Workspace Above First",
                        "layout.empty-workspace-above-first",
                        |c| c.layout.empty_workspace_above_first,
                    )
                    .keywords(&["blank", "top"]),
                )
                .setting(
                    Setting::switch(
                        "Repeat Switches Back",
                        "input.workspace-auto-back-and-forth",
                        |c| c.input.workspace_auto_back_and_forth,
                    )
                    .subtitle("Switching to the current workspace goes to the one before it")
                    .keywords(&["back and forth", "previous workspace"]),
                )
                .setting(Setting::page("Named Workspaces", "workspaces")),
        )
        .group(
            Group::new("Focus")
                .setting(pointer_follows_focus())
                .setting(
                    Setting::switch(
                        "Pointer Follows Focused Monitor",
                        "input.warp-mouse-to-focused-monitor",
                        |c| c.input.warp_mouse_to_focused_monitor,
                    )
                    .keywords(&["warp", "teleport", "pointer", "mouse"]),
                ),
        )
        .subpage(super::workspaces::category())
}

/// The shadow under each workspace in the overview, set like windows' shadow.
fn workspace_shadow() -> Setting {
    Setting::switch("Workspace Shadow", "overview.workspace-shadow", |c| {
        !c.overview.workspace_shadow.off
    })
    .style(BoolStyle::OnOff)
    .keywords(&["drop shadow", "depth", "expose"])
    .expands(vec![
        Setting::number("Softness", "overview.workspace-shadow.softness", |c| {
            c.overview.workspace_shadow.softness
        })
        .range(0., 128., 1.)
        .slider()
        .format(|x| format!("{x:.0} px"))
        .keywords(&["blur"]),
        Setting::number("Spread", "overview.workspace-shadow.spread", |c| {
            c.overview.workspace_shadow.spread
        })
        .range(-64., 64., 1.)
        .slider()
        .format(|x| format!("{x:.0} px")),
        Setting::color("Color", "overview.workspace-shadow.color", |c| {
            c.overview.workspace_shadow.color
        }),
    ])
}

const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-left", "bottom-right"];

/// Corners of the screen that open the overview when the pointer is pushed into them.
fn hot_corners() -> Setting {
    let corner = |title, path, get| Setting::switch(title, path, get).writes_with(write_corner);
    Setting::switch("Hot Corners", "gestures.hot-corners.off", |c| {
        c.gestures.hot_corners.off
    })
    .style(BoolStyle::Presence)
    .inverted()
    .keywords(&["overview", "expose", "corner", "activities"])
    .expands(vec![
        corner("Top Left", "gestures.hot-corners.top-left", |c: &Config| {
            let corners = c.gestures.hot_corners;
            corners.top_left || !(corners.top_right || corners.bottom_left || corners.bottom_right)
        }),
        corner("Top Right", "gestures.hot-corners.top-right", |c| {
            c.gestures.hot_corners.top_right
        }),
        corner("Bottom Left", "gestures.hot-corners.bottom-left", |c| {
            c.gestures.hot_corners.bottom_left
        }),
        corner("Bottom Right", "gestures.hot-corners.bottom-right", |c| {
            c.gestures.hot_corners.bottom_right
        }),
    ])
}

/// Turns one hot corner on or off. Naming no corner means the top-left one, so turning one on
/// names the top-left too when it was on that way. Turning the last one off turns hot corners off
/// instead, leaving it named for when they're turned back on.
fn write_corner(doc: &mut Document, path: &[&'static str], input: Input) {
    let Input::Bool(on) = input else {
        panic!("{input:?} doesn't fit a hot corner");
    };
    let (corner, section) = path.split_last().expect("a corner's path names it");
    let at = |name: &'static str| [section, &[name]].concat();

    let mut corners: Vec<&str> = CORNERS
        .into_iter()
        .filter(|name| doc.get(&at(name)).is_some())
        .collect();
    if corners.is_empty() {
        corners.push("top-left");
    }
    corners.retain(|name| name != corner);
    if on {
        corners.push(corner);
    }
    if corners.is_empty() {
        doc.set(&at("off"), Vec::new());
        return;
    }
    for name in CORNERS {
        if !corners.contains(&name) {
            doc.remove(&at(name));
        } else if doc.get(&at(name)).is_none() {
            doc.set(&at(name), Vec::new());
        }
    }
}

/// Dragging something to the top or bottom edge in the overview switches workspaces.
fn edge_switch() -> Setting {
    Setting::switch(
        "Switch Workspace When Dragging",
        "gestures.dnd-edge-workspace-switch.trigger-height",
        |c| c.gestures.dnd_edge_workspace_switch.trigger_height > 0.,
    )
    .subtitle("At the top and bottom edges in the overview")
    .writes_with(write_edge_switch)
    .keywords(&["drag and drop", "dnd", "edge", "overview"])
    .expands(vec![
        Setting::number(
            "Edge Size",
            "gestures.dnd-edge-workspace-switch.trigger-height",
            |c| c.gestures.dnd_edge_workspace_switch.trigger_height,
        )
        .range(1., 200., 1.)
        .slider()
        .format(|x| format!("{x:.0} px")),
        Setting::number(
            "Delay",
            "gestures.dnd-edge-workspace-switch.delay-ms",
            |c| c.gestures.dnd_edge_workspace_switch.delay_ms.into(),
        )
        .range(0., 1000., 10.)
        .slider()
        .format(|x| format!("{x:.0} ms")),
        Setting::number(
            "Speed",
            "gestures.dnd-edge-workspace-switch.max-speed",
            |c| c.gestures.dnd_edge_workspace_switch.max_speed,
        )
        .range(100., 5000., 100.)
        .slider()
        .format(|x| format!("{x:.0} px/s")),
    ])
}

/// The edge switch has no off of its own: an edge 0 px tall never triggers. Turning it back on
/// gives the default size.
fn write_edge_switch(doc: &mut Document, path: &[&'static str], input: Input) {
    let Input::Bool(on) = input else {
        panic!("{input:?} doesn't fit the edge switch");
    };
    if on {
        doc.remove(path);
    } else {
        doc.set(path, vec![Value::Int(0)]);
    }
}

/// Where the pointer goes when the keyboard moves the focus to a window.
fn pointer_follows_focus() -> Setting {
    Setting::choice("Pointer Follows Focus", "input.warp-mouse-to-focus", |c| {
        let warp = c.input.warp_mouse_to_focus?;
        Some(match warp.mode {
            None => "into",
            Some(WarpMouseToFocusMode::CenterXy) => "center-xy",
            Some(WarpMouseToFocusMode::CenterXyAlways) => "center-xy-always",
        })
    })
    .option(None, "Off")
    .option(Some("into"), "Into the Window")
    .option(Some("center-xy"), "To the Center")
    .option(Some("center-xy-always"), "Always to the Center")
    .writes_with(write_pointer_follows_focus)
    .keywords(&["warp", "teleport", "pointer", "mouse"])
}

/// `warp-mouse-to-focus`, with its mode as a property: none moves the pointer only as far as into
/// the window.
fn write_pointer_follows_focus(doc: &mut Document, path: &[&'static str], input: Input) {
    let Input::Choice(mode) = input else {
        panic!("{input:?} doesn't fit Pointer Follows Focus");
    };
    match mode {
        None => {
            doc.remove(path);
        }
        Some("into") => doc.set_node(path, Vec::new(), Vec::new()),
        Some(mode) => doc.set_node(
            path,
            Vec::new(),
            vec![(String::from("mode"), Value::Str(mode.to_owned()))],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Control;

    /// Writes `input` to the setting at `path` among `settings` and what they hold.
    fn write(settings: &[Setting], path: &str, text: &str, input: Input) -> String {
        fn find<'a>(settings: &'a [Setting], path: &str) -> Option<&'a Setting> {
            settings.iter().find_map(|setting| {
                (setting.path == path && !matches!(setting.control, Control::Page { .. }))
                    .then_some(setting)
                    .or_else(|| find(&setting.children, path))
            })
        }
        let setting = find(settings, path).expect("the setting is on the page");
        let mut doc = Document::parse(text.to_owned()).unwrap();
        setting.write(&mut doc, input);
        doc.text().to_owned()
    }

    #[test]
    fn hot_corners_are_named_whenever_one_changes() {
        let corners = [hot_corners()];
        let top_left = "gestures.hot-corners.top-left";
        let top_right = "gestures.hot-corners.top-right";

        // Naming none means the top-left one, which stays on when another is turned on.
        let out = write(&corners, top_right, "", Input::Bool(true));
        assert_eq!(
            out,
            "gestures {\n    hot-corners {\n        top-left\n        top-right\n    }\n}\n"
        );

        // Turning the implied top-left off leaves the other one.
        let text = "gestures {\n    hot-corners {\n        top-right\n    }\n}\n";
        let out = write(&corners, top_left, text, Input::Bool(false));
        assert_eq!(out, text);

        // Turning the last one off turns hot corners off, and keeps it named.
        let out = write(&corners, top_right, text, Input::Bool(false));
        assert_eq!(
            out,
            "gestures {\n    hot-corners {\n        top-right\n        off\n    }\n}\n"
        );

        // Turning hot corners back on gives that corner again.
        let out = write(
            &corners,
            "gestures.hot-corners.off",
            &out,
            Input::Bool(true),
        );
        assert_eq!(out, text);
    }

    #[test]
    fn the_edge_switch_is_off_as_an_edge_with_no_size() {
        let switch = [edge_switch()];
        let path = "gestures.dnd-edge-workspace-switch.trigger-height";
        let off = write(&switch, path, "", Input::Bool(false));
        assert_eq!(
            off,
            "gestures {\n    dnd-edge-workspace-switch {\n        trigger-height 0\n    }\n}\n"
        );
        let on = write(&switch, path, &off, Input::Bool(true));
        assert!(!on.contains("trigger-height"), "{on}");
    }

    #[test]
    fn pointer_follows_focus_writes_its_mode_as_a_property() {
        let choice = [pointer_follows_focus()];
        let path = "input.warp-mouse-to-focus";
        let out = write(&choice, path, "", Input::Choice(Some("center-xy")));
        assert_eq!(
            out,
            "input {\n    warp-mouse-to-focus mode=\"center-xy\"\n}\n"
        );
        let out = write(&choice, path, &out, Input::Choice(Some("into")));
        assert_eq!(out, "input {\n    warp-mouse-to-focus\n}\n");
        let out = write(&choice, path, &out, Input::Choice(None));
        assert!(!out.contains("warp-mouse-to-focus"), "{out}");
    }
}
