//! Tests for the tiling host: mostly with the built-in fallback layout, which puts windows side by
//! side, each half the working area wide, and a few with the shipped layouts, to check that they
//! run in the engine.
//!
//! The test output is 1280 × 720 with 16 px gaps.

use std::fmt::Write as _;

use insta::assert_snapshot;

use super::*;
use crate::utils::ResizeEdge;

fn options_for(layout: &str) -> Options {
    Options {
        tiling: niri_config::Tiling {
            layout: niri_config::TilingLayout::BuiltIn(String::from(layout)),
            ..niri_config::Tiling::default()
        },
        ..Options::default()
    }
}

/// Tiles in the order they were opened, with their positions on screen and which one has focus.
fn format_tiles(layout: &Layout<TestWindow>) -> String {
    let mut buf = String::new();
    let ws = layout.active_workspace().unwrap();
    let focused = layout.focus().map(|win| win.0.id);
    let mut tiles: Vec<_> = ws.tiles_with_render_positions().collect();
    tiles.sort_by_key(|(tile, _, _)| tile.window().id());
    for (tile, pos, _visible) in tiles {
        let Size { w, h, .. } = tile.tile_size();
        let Point { x, y, .. } = pos;
        let mark = if Some(tile.window().0.id) == focused {
            " focused"
        } else {
            ""
        };
        writeln!(
            &mut buf,
            "{w:>4.0} × {h:>3.0} at x:{x:>5.0} y:{y:>3.0}{mark}"
        )
        .unwrap();
    }
    buf
}

fn settle() -> [Op; 5] {
    [
        Op::Communicate(1),
        Op::Communicate(2),
        Op::Communicate(3),
        Op::Communicate(4),
        Op::CompleteAnimations,
    ]
}

fn add_window(id: usize) -> Op {
    Op::AddWindow {
        params: TestWindowParams::new(id),
    }
}

#[test]
fn layout_places_windows_and_moves_the_camera() {
    let mut ops = vec![
        Op::AddOutput(1),
        add_window(1),
        add_window(2),
        add_window(3),
    ];
    ops.extend(settle());
    let mut layout = check_ops_with_options(options_for("fallback"), ops);

    // The third window is off to the right, so the camera followed it.
    assert_snapshot!(format_tiles(&layout), @"
    616 × 688 at x:-1248 y: 16
    616 × 688 at x: -616 y: 16
    616 × 688 at x:   16 y: 16 focused
    ");

    // Closing the focused window focuses the one before it, and the camera follows it.
    let mut ops = vec![Op::CloseWindow(3)];
    ops.extend(settle());
    check_ops_on_layout(&mut layout, ops);
    assert_snapshot!(format_tiles(&layout), @"
    616 × 688 at x: -616 y: 16
    616 × 688 at x:   16 y: 16 focused
    ");
}

#[test]
fn niri_layout_runs_in_the_engine() {
    let mut ops = vec![
        Op::AddOutput(1),
        add_window(1),
        add_window(2),
        add_window(3),
    ];
    ops.extend([
        Op::LayoutAction("focus-column-left", vec![], None),
        Op::LayoutAction("consume-or-expel-window-left", vec![], None),
    ]);
    ops.extend(settle());
    let layout = check_ops_with_options(options_for("niri"), ops);
    assert_snapshot!(format_tiles(&layout), @"
    616 × 336 at x:   16 y: 16
    616 × 336 at x:   16 y:368 focused
    616 × 688 at x:  648 y: 16
    ");
}

#[test]
fn bento_layout_runs_in_the_engine() {
    let mut ops = vec![
        Op::AddOutput(1),
        add_window(1),
        add_window(2),
        add_window(3),
    ];
    let half = || vec![niri_config::TilingOption::String(String::from("50%"))];
    ops.extend([
        Op::FocusWindow(2),
        Op::LayoutAction("set-height", half(), None),
        Op::FocusWindow(3),
        Op::LayoutAction("set-height", half(), None),
    ]);
    ops.extend(settle());
    let layout = check_ops_with_options(options_for("bento"), ops);
    assert_snapshot!(format_tiles(&layout), @"
      616 × 688 at x: -616 y: 16
      616 × 336 at x:   16 y: 16
      616 × 336 at x:  648 y: 16 focused
    ");
}

#[test]
fn windows11_layout_runs_in_the_engine() {
    let mut ops = vec![
        Op::AddOutput(1),
        add_window(1),
        add_window(2),
        Op::FocusWindow(2),
        Op::LayoutAction("snap-left", vec![], None),
        Op::FocusWindow(1),
        Op::LayoutAction("snap-right", vec![], None),
        add_window(3),
    ];
    ops.extend(settle());
    let layout = check_ops_with_options(options_for("windows11"), ops);
    // The third window opens at the size it asks for, centred.
    assert_snapshot!(format_tiles(&layout), @"
      616 × 688 at x:  648 y: 16
      616 × 688 at x:   16 y: 16
      100 × 200 at x:  590 y:260 focused
    ");
}

#[test]
fn a_window_the_engine_hides_has_no_place_in_the_view() {
    let mut ops = vec![
        Op::AddOutput(1),
        add_window(1),
        add_window(2),
        Op::FocusWindow(2),
        Op::LayoutAction("minimize", vec![], None),
    ];
    ops.extend(settle());
    let layout = check_ops_with_options(options_for("windows11"), ops);
    let mut placed = Vec::new();
    layout.with_windows(|win, _, _, place| {
        placed.push((*win.id(), place.tile_pos_in_workspace_view.is_some()));
    });
    placed.sort();
    assert_eq!(placed, [(1, true), (2, false)]);
}

/// Starts dragging window 3 of a windows11 workspace by a point inside it, and moves the pointer
/// `dx` to the right.
fn drag_windows11(dx: f64) -> Layout<TestWindow> {
    let mut ops = vec![
        Op::AddOutput(1),
        add_window(1),
        add_window(2),
        add_window(3),
    ];
    ops.extend(settle());
    ops.extend([
        Op::InteractiveMoveBegin {
            window: 3,
            output_idx: 1,
            px: 600.,
            py: 300.,
        },
        Op::InteractiveMoveUpdate {
            window: 3,
            output_idx: 1,
            px: 600. + dx,
            py: 300.,
        },
    ]);
    check_ops_with_options(options_for("windows11"), ops)
}

/// Ends the drag, so that no engine events stay queued for the next test on the thread.
fn drop_windows11(layout: &mut Layout<TestWindow>) {
    let mut ops = vec![Op::InteractiveMoveEnd { window: 3 }];
    ops.extend(settle());
    check_ops_on_layout(layout, ops);
}

#[test]
fn a_dragged_window_stays_the_engines_which_places_it_under_the_pointer() {
    let mut layout = drag_windows11(12.);
    assert!(matches!(
        layout.interactive_move,
        Some(InteractiveMoveState::Engine { .. })
    ));
    let before = format_tiles(&layout);

    // windows11 hears the move with the next frame, and keeps the window under the pointer.
    layout.send_drag_move();
    check_ops_on_layout(&mut layout, settle());
    // The pointer moved 12 px to the right, and so did window 3.
    assert_snapshot!(before, @"
      100 × 200 at x:  590 y:260
      100 × 200 at x:  622 y:292
      100 × 200 at x:  654 y:324 focused
    ");
    assert_snapshot!(format_tiles(&layout), @"
      100 × 200 at x:  590 y:260
      100 × 200 at x:  622 y:292
      100 × 200 at x:  666 y:324 focused
    ");
    drop_windows11(&mut layout);
}

#[test]
fn dragging_under_windows11_leaves_the_view_alone() {
    // The camera is the engine's, so bento never scrolls it during a drag, and windows11's
    // never moves.
    let mut layout = drag_windows11(12.);
    for (_, _, ws) in layout.workspaces() {
        assert!(!ws.scrolling().is_camera_gesture());
    }
    drop_windows11(&mut layout);
}

/// An engine that has focus follow the pointer, up to a quarter of the view's width away.
const FOLLOWING: &str = r#"
export const meta = { api: 2, name: "following" };
export default function create(bento) {
    bento.setFocusFollowsMouse(true, { maxScroll: 0.25 });
    bento.addEventListener("windowadd", (e) => {
        e.window.place({ x: 0, y: 0, w: 100, h: 100 });
        e.window.focus();
    });
}
"#;

#[test]
fn the_engine_says_whether_focus_follows_the_pointer() {
    use crate::layout::tiling::host::FocusFollowsMouse;

    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    let layout = check_ops_with_options(options_for_source("following", FOLLOWING), ops.clone());
    assert_eq!(
        layout.focus_follows_mouse(),
        Some(FocusFollowsMouse {
            max_scroll: Some(0.25)
        })
    );

    // windows11 never asks for it.
    let layout = check_ops_with_options(options_for("windows11"), ops);
    assert_eq!(layout.focus_follows_mouse(), None);
}

#[test]
fn layout_action_binds_are_checked_against_declared_args() {
    use crate::layout::tiling::engine;

    let config = niri_config::Config::parse_mem_with_engine(
        r#"
        tiling {
            layout "bento"
        }
        "#,
        r#"
        binds {
            Mod+A { set-width "+10%"; }
            Mod+B { focus-in-stack 1; }
            Mod+C { focus-index 2; }
            Mod+D { set-width true; }
            Mod+E { focus-index "second"; }
            Mod+F { focus-index; }
            Mod+G { swap 1; }
            Mod+H { nope; }
            Mod+I { split-h; }
            Mod+J { focus-column-left; }
        }
        "#,
    )
    .unwrap();

    let problems = engine::check(&config).unwrap_err();
    assert_eq!(
        problems,
        [
            r#"the "change" argument of action "set-width" must be a size, like "50%" or "+10%""#,
            r#"the "index" argument of action "focus-index" must be a number"#,
            r#"action "focus-index" needs its "index" argument"#,
            r#"action "swap" takes no arguments, not 1"#,
            r#"the bento layout engine has no action called "nope""#,
            // niri's names belong to niri.js.
            r#"the bento layout engine has no action called "focus-column-left""#,
        ]
    );
}

#[test]
fn engine_actions_cannot_take_native_names() {
    use crate::layout::tiling::engine;

    let dir = std::env::temp_dir().join(format!("bento-engine-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("clash.js");
    std::fs::write(
        &path,
        r#"
        export const meta = { api: 2, name: "clash", actions: { spawn: { description: "x" } } };
        export default function create(bento) {}
        "#,
    )
    .unwrap();

    let mut config = niri_config::Config::default();
    config.tiling.layout = niri_config::TilingLayout::File(path);
    let problems = engine::check(&config).unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(problems.len(), 1);
    assert!(
        problems[0].contains(
            r#"the layout engine's action "spawn" has the name of one of bento's actions"#
        ),
        "{problems:?}"
    );
}

/// An engine file that declares a setting and a window rule property of every type, in a
/// directory of its own that the caller removes.
fn typed_engine(name: &str) -> (std::path::PathBuf, niri_config::TilingLayout) {
    let dir = std::env::temp_dir().join(format!("bento-engine-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("typed.js");
    std::fs::write(
        &path,
        r##"
        export const meta = {
            api: 2,
            name: "typed",
            settings: {
                "center": { type: "choice", choices: ["never", "always"], default: "never" },
                "width": { type: "size", default: "50%" },
                "presets": { type: "size", list: true, default: ["33%", "50%"] },
                "flag": { type: "boolean", default: false },
                "gap": { type: "number", default: 5 },
                "color": { type: "string", default: "#fff" },
                "tint": { type: "color", default: "#102030" },
                "glow": { type: "gradient", default: null },
            },
            windowRules: {
                "width": { type: "size" },
                "open-maximized": { type: "boolean", default: false },
                "tab-tint": { type: "color" },
                "tab-glow": { type: "gradient" },
            },
        };
        export default function create(bento) {}
        "##,
    )
    .unwrap();
    (dir, niri_config::TilingLayout::File(path))
}

fn strings(values: &[&str]) -> Vec<niri_config::TilingOption> {
    let string = |v: &&str| niri_config::TilingOption::String(String::from(*v));
    values.iter().map(string).collect()
}

#[test]
fn engine_settings_and_rules_are_converted_by_their_declared_types() {
    use niri_config::{EngineRules, TilingOption};
    use serde_json::json;

    use crate::layout::tiling::engine;

    let (dir, layout) = typed_engine("convert");
    let tiling = niri_config::Tiling {
        layout,
        settings: vec![
            (String::from("center"), strings(&["always"])),
            // A size with no value is left to the window.
            (String::from("width"), vec![]),
            (String::from("presets"), strings(&["25%", "800"])),
            (String::from("nope"), vec![TilingOption::Bool(true)]),
        ],
        ..niri_config::Tiling::default()
    };
    engine::ensure_loaded(&tiling);

    // Settings the config leaves out, or gets wrong, have their defaults.
    let settings = engine::settings_json(&tiling);
    assert_eq!(
        settings,
        json!({
            "center": "always",
            "width": null,
            "presets": [{ "proportion": 0.25 }, { "fixed": 800 }],
            "flag": false,
            "gap": 5.0,
            "color": "#fff",
            "tint": "#102030",
            "glow": null,
        })
    );

    let glow = niri_ipc::LayoutEngineGradient {
        from: String::from("#f00"),
        to: String::from("#00f"),
        angle: Some(90.),
        relative_to: Some(String::from("view")),
        color_space: None,
    };
    let rules = EngineRules(vec![
        (String::from("width"), strings(&["67%"])),
        (
            String::from("open-maximized"),
            vec![TilingOption::Bool(true)],
        ),
        (String::from("tab-tint"), strings(&["#abc"])),
        (String::from("tab-glow"), vec![TilingOption::Gradient(glow)]),
        (String::from("nope"), vec![TilingOption::Bool(true)]),
    ]);
    // Only what the rules set, and what the engine declares.
    assert_eq!(
        engine::rules_json(&rules),
        json!({
            "width": { "proportion": 0.67 },
            "open-maximized": true,
            "tab-tint": "#abc",
            "tab-glow": { "from": "#f00", "to": "#00f", "angle": 90.0, "relativeTo": "view" },
        })
    );
    assert_eq!(engine::rules_json(&EngineRules::default()), json!({}));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn engine_settings_and_rules_are_checked_against_the_running_engine() {
    use niri_config::{EngineRules, EngineWindowRule, TilingOption};

    use crate::layout::tiling::engine;

    let (dir, layout) = typed_engine("check");
    let tiling = niri_config::Tiling {
        layout,
        settings_file: None,
        settings: vec![
            (String::from("nope"), vec![TilingOption::Bool(true)]),
            (String::from("center"), strings(&["sideways"])),
            (String::from("width"), strings(&["+10%"])),
            (String::from("presets"), vec![TilingOption::Bool(true)]),
            (String::from("gap"), vec![]),
            (String::from("flag"), vec![TilingOption::Bool(true)]),
            (String::from("tint"), strings(&["blue"])),
            (String::from("glow"), strings(&["#fff"])),
        ],
        output_settings: vec![niri_config::ScopedSettings {
            name: String::from("DP-2"),
            settings: vec![(String::from("tint"), strings(&["#12"]))],
        }],
        workspace_settings: vec![niri_config::ScopedSettings {
            name: String::from("web"),
            settings: vec![(String::from("nope"), vec![TilingOption::Bool(true)])],
        }],
        window_rules: vec![EngineWindowRule {
            matches: Vec::new(),
            excludes: Vec::new(),
            properties: EngineRules(vec![
                (String::from("width"), strings(&["50%"])),
                (String::from("open-maximized"), strings(&["yes"])),
                (String::from("tab-tint"), strings(&["red"])),
                (String::from("zzz"), vec![TilingOption::Bool(true)]),
            ]),
        }],
    };
    let config = niri_config::Config {
        tiling,
        ..niri_config::Config::default()
    };

    let problems = engine::check(&config).unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        problems,
        [
            r#"the typed layout engine has no setting called "nope""#,
            r#"layout engine setting "center" must be one of ["never", "always"]"#,
            r#"layout engine setting "width" must be a size, like "50%" or "800""#,
            r#"layout engine setting "presets" must be a size, like "50%" or "800""#,
            r#"layout engine setting "gap" needs a value"#,
            r##"layout engine setting "tint" must be a colour, like "#rrggbb" or "#rrggbbaa""##,
            r##"layout engine setting "glow" must be a gradient, like `from="#000" to="#fff"`"##,
            r##"layout engine setting "tint" of output "DP-2" must be a colour, like "#rrggbb" or "#rrggbbaa""##,
            r#"the typed layout engine has no setting called "nope" of workspace "web""#,
            r#"layout engine window rule "open-maximized" must be true or false"#,
            r##"layout engine window rule "tab-tint" must be a colour, like "#rrggbb" or "#rrggbbaa""##,
            r#"the typed layout engine has no window rule called "zzz""#,
        ]
    );
}

#[test]
fn engine_defaults_must_fit_their_types() {
    use crate::layout::tiling::engine;

    let dir = std::env::temp_dir().join(format!("bento-engine-defaults-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("wrong.js");
    std::fs::write(
        &path,
        r#"
        export const meta = {
            api: 2,
            name: "wrong",
            settings: { "center": { type: "choice", choices: ["a"], default: "b" } },
        };
        export default function create(bento) {}
        "#,
    )
    .unwrap();

    let mut config = niri_config::Config::default();
    config.tiling.layout = niri_config::TilingLayout::File(path);
    let problems = engine::check(&config).unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(problems.len(), 1);
    assert!(
        problems[0].contains(r#"default for its setting "center" is wrong"#),
        "{problems:?}"
    );
}

#[test]
fn layout_engine_ipc_info_has_settings_and_actions() {
    use niri_ipc::{
        LayoutEngineActionArgType, LayoutEngineOptionType, LayoutEngineOptionValue,
        LayoutEngineSource,
    };

    use crate::layout::tiling::engine;

    let tiling = niri_config::Tiling {
        layout: niri_config::TilingLayout::BuiltIn(String::from("bento")),
        settings: vec![(
            String::from("gravity"),
            vec![niri_config::TilingOption::Bool(false)],
        )],
        ..niri_config::Tiling::default()
    };
    engine::ensure_loaded(&tiling);
    let info = engine::ipc_info(&tiling).unwrap();

    assert_eq!(info.name, "bento");
    assert_eq!(info.source, LayoutEngineSource::BuiltIn {});

    let gravity = &info.settings[0];
    assert_eq!(gravity.name, "gravity");
    assert_eq!(gravity.r#type, LayoutEngineOptionType::Boolean);
    assert!(!gravity.list);
    assert_eq!(
        gravity.default,
        Some(LayoutEngineOptionValue::Boolean(true))
    );
    assert_eq!(gravity.value, Some(LayoutEngineOptionValue::Boolean(false)));
    assert!(gravity.description.is_some());

    let actions: Vec<_> = info.actions.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(actions[0], "focus-left");
    // Wherever they are: the engine adds actions after them.
    for action in ["split-h", "split-v", "swap", "stuff"] {
        assert!(actions.contains(&action), "{actions:?}");
    }

    let width = info.actions.iter().find(|a| a.name == "set-width").unwrap();
    assert_eq!(width.args.len(), 1);
    assert_eq!(width.args[0].r#type, Some(LayoutEngineActionArgType::Size));
}

/// Checks the native action table against the actions `bento msg action` knows. Actions only
/// configs have, like `suspend`, aren't in that list, so this can't catch those.
#[test]
fn native_action_table_lists_every_bindable_action() {
    use clap::Subcommand as _;

    let declared: Vec<_> = niri_config::actions::native_actions()
        .into_iter()
        .map(|action| action.name)
        .collect();
    let actions = niri_ipc::Action::augment_subcommands(clap::Command::new("action"));
    for action in actions.get_subcommands() {
        let name = action.get_name();
        if declared.iter().any(|d| d == name) || name == "layout-action" {
            continue;
        }
        // Actions only for the command line, like `focus-window --id`, don't parse in a config.
        for args in ["", " 1", " \"x\""] {
            let text = format!("binds {{\n    Mod+A {{ {name}{args}; }}\n}}");
            assert!(
                niri_config::Config::parse_mem(&text).is_err(),
                "{name} can be bound but isn't in the native action table"
            );
        }
    }
}

/// Options for an API 2 layout engine from `source`, which runs from a file.
fn options_for_source(name: &str, source: &str) -> Options {
    // Each call gets a file of its own: tests that run at the same time and load the same engine
    // would otherwise write it over while another reads it, and that one would get an empty file.
    static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("bento-engine-{name}-{pid}-{call}"));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.js"));
    std::fs::write(&path, source).unwrap();
    Options {
        tiling: niri_config::Tiling {
            layout: niri_config::TilingLayout::File(path),
            ..niri_config::Tiling::default()
        },
        ..Options::default()
    }
}

/// An engine that places windows in the left half of their workspace, and tells what it saw
/// through `bento.exposeState`.
const RECORDER: &str = r#"
export const meta = { api: 2, name: "recorder", floating: false };
export default function create(bento) {
    const log = [];
    // Window ids are unique across the process, so windows go by the order the engine saw them.
    const seen = new Map();
    const n = (win) => {
        if (!seen.has(win.id)) seen.set(win.id, seen.size + 1);
        return seen.get(win.id);
    };
    bento.exposeState(() => ({
        monitors: bento.monitors.map((m) => [m.name, m.workspaces.length, m.activeWorkspace.index]),
        windows: bento.windows.map((w) => [n(w), w.workspace.monitor.name, w.workspace.index]),
        log,
    }));
    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        log.push(["windowadd", n(win), e.reason]);
        const area = win.workspace.tilingArea;
        win.place({ x: area.x, y: area.y, w: area.w / 2, h: area.h });
        win.focus();
        win.addEventListener("move", (m) => log.push(["move", n(win), m.from.index, m.to.index]));
        win.addEventListener("floatrequest", (f) => log.push(["floatrequest", n(win), f.reason]));
    });
}
"#;

#[test]
fn one_engine_sees_every_monitor_and_workspace() {
    let ops = [
        Op::AddOutput(1),
        Op::AddOutput(2),
        add_window(1),
        Op::FocusOutput(2),
        add_window(2),
    ];
    let layout = check_ops_with_options(options_for_source("sees-all", RECORDER), ops);
    drop(layout);

    let state = crate::layout::tiling::engine::exposed_state().unwrap();
    // Each monitor has its window's workspace and an empty one below.
    assert_eq!(
        state["monitors"],
        serde_json::json!([["output1", 2, 0], ["output2", 2, 0]])
    );
    assert_eq!(
        state["windows"],
        serde_json::json!([[1, "output1", 0], [2, "output2", 0]])
    );
}

#[test]
fn workspaces_have_the_settings_of_their_output_and_their_own() {
    use niri_config::{ScopedSettings, TilingOption};

    use crate::layout::tiling::engine;

    let source = r#"
        export const meta = {
            api: 2,
            name: "scoped",
            settings: { rows: { type: "number", default: 1 } },
        };
        export default function create(bento) {
            bento.exposeState(() => ({
                top: bento.settings.rows,
                workspaces: bento.monitors.flatMap((m) =>
                    m.workspaces.map((ws) => [m.name, ws.name, ws.settings.rows]),
                ),
            }));
        }
    "#;
    let rows = |rows: f64| vec![(String::from("rows"), vec![TilingOption::Number(rows)])];
    let mut options = options_for_source("scoped-options", source);
    options.tiling.settings = rows(4.);
    options.tiling.output_settings = vec![ScopedSettings {
        name: String::from("output2"),
        settings: rows(6.),
    }];
    options.tiling.workspace_settings = vec![ScopedSettings {
        name: String::from("ws1"),
        settings: rows(8.),
    }];

    let ops = [
        Op::AddOutput(1),
        Op::SetWorkspaceName {
            new_ws_name: 1,
            ws_name: None,
        },
        Op::AddOutput(2),
    ];
    let layout = check_ops_with_options(options, ops);
    drop(layout);

    let state = engine::exposed_state().unwrap();
    // `Bento.settings` stays the top-level ones.
    assert_eq!(state["top"], serde_json::json!(4));
    let workspaces = state["workspaces"].as_array().unwrap();
    let rows_of = |monitor: &str, name: Option<&str>| {
        let found = workspaces
            .iter()
            .find(|ws| ws[0] == monitor && ws[1] == serde_json::json!(name));
        found.map(|ws| ws[2].clone())
    };
    assert_eq!(rows_of("output1", Some("ws1")), Some(serde_json::json!(8)));
    assert_eq!(rows_of("output2", None), Some(serde_json::json!(6)));
    // The empty workspace below it is no one's in particular.
    assert_eq!(rows_of("output1", None), Some(serde_json::json!(4)));
}

#[test]
fn windows_moved_between_workspaces_are_told_to_the_engine() {
    let ops = [
        Op::AddOutput(1),
        add_window(1),
        Op::MoveWindowToWorkspace {
            window_id: Some(1),
            workspace_idx: 1,
        },
    ];
    let layout = check_ops_with_options(options_for_source("moves", RECORDER), ops);
    drop(layout);

    let state = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(
        state["log"],
        serde_json::json!([["windowadd", 1, "open"], ["move", 1, 0, 1]])
    );
}

#[test]
fn engines_without_floating_get_float_requests() {
    let ops = [
        Op::AddOutput(1),
        add_window(1),
        Op::ToggleWindowFloating { id: Some(1) },
    ];
    let layout = check_ops_with_options(options_for_source("float", RECORDER), ops);

    assert!(!layout.active_workspace().unwrap().is_floating(&1));
    let state = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(
        state["log"],
        serde_json::json!([["windowadd", 1, "open"], ["floatrequest", 1, "action"]])
    );
}

#[test]
fn nodes_that_the_engine_draws_are_in_the_workspace_tree() {
    let source = r##"
    export const meta = { api: 2, name: "boxes" };
    export default function create(bento) {
        bento.addEventListener("windowadd", (e) => {
            const win = e.window;
            win.place({ x: 0, y: 0, w: 100, h: 100 });
            win.focus();
            const box = bento.createNode("box", { rect: { x: 0, y: 0, w: 10, h: 10 }, background: "#fff" });
            win.workspace.tree.append(box);
        });
    }
    "##;
    let ops = [Op::AddOutput(1), add_window(1)];
    let layout = check_ops_with_options(options_for_source("boxes", source), ops);

    let ws = layout.active_workspace().unwrap();
    let engine_id = ws.scrolling().engine_id_of(&1).unwrap();
    let tree = ws.scrolling().tree();
    let root = tree.root_id();
    // The window is at the bottom, and what the engine drew goes above it.
    assert_eq!(
        tree.children(root),
        [format!("w{engine_id}"), String::from("n1")]
    );
    assert_eq!(tree.window_order(), [engine_id]);
    assert_eq!(
        tree.drawn("n1").unwrap().rect,
        Rectangle::new(Point::from((0., 0.)), Size::from((10., 10.)))
    );
}

/// An engine that puts a window at the top left of its workspace and draws buttons around it: one
/// below it, one above it that overlaps it, one far from it, and a panel with a button in it. The
/// buttons tell what they got through `bento.exposeState`, as `[button, event, button number,
/// pointer x, pointer y, ctrl, wheel y]`.
const BUTTONS: &str = r#"
export const meta = { api: 2, name: "buttons" };
export default function create(bento) {
    const log = [];
    bento.exposeState(() => ({ log }));
    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        win.place({ x: 0, y: 0, w: 100, h: 100 });
        win.focus();
        const tree = win.workspace.tree;
        const button = (name, rect, parent, before) => {
            const node = bento.createNode("box", { rect, interactive: true });
            for (const type of ["pointerenter", "pointerleave", "pointermove", "pointerdown", "pointerup", "click", "wheel"]) {
                node.addEventListener(type, (p) => {
                    log.push([name, type, p.button, p.pointer.x, p.pointer.y, p.modifiers.ctrl, p.delta.y]);
                });
            }
            parent.append(node, before);
            return node;
        };
        button("below", { x: 0, y: 0, w: 30, h: 30 }, tree, win.node);
        button("above", { x: 50, y: 50, w: 100, h: 100 }, tree);
        button("far", { x: 500, y: 0, w: 50, h: 50 }, tree);
        const panel = bento.createNode("box", { rect: { x: 600, y: 0, w: 100, h: 100 } });
        tree.append(panel);
        const inner = button("inner", { x: 610, y: 10, w: 20, h: 20 }, panel);
        panel.addEventListener("click", (p) => log.push(["panel", "click", p.target === inner]));
    });
}
"#;

fn buttons_layout() -> Layout<TestWindow> {
    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    check_ops_with_options(options_for_source("buttons", BUTTONS), ops)
}

/// The id of the interactive node under a point of the view, if there's one.
fn node_under(layout: &Layout<TestWindow>, x: f64, y: f64) -> Option<String> {
    let output = layout.active_output().unwrap();
    layout
        .node_under(output, Point::from((x, y)))
        .map(|hit| hit.node)
}

fn node_log() -> serde_json::Value {
    crate::layout::tiling::engine::exposed_state().unwrap()["log"].clone()
}

#[test]
fn nodes_are_under_the_pointer_unless_a_window_is_above_them() {
    let layout = buttons_layout();

    // The nodes are created in this order, as n1 to n5.
    // Over the window, the node above it takes the pointer.
    assert_eq!(node_under(&layout, 75., 75.).as_deref(), Some("n2"));
    // Past the window it's still the node's.
    assert_eq!(node_under(&layout, 120., 120.).as_deref(), Some("n2"));
    // The node below the window is covered by it.
    assert_eq!(node_under(&layout, 10., 10.), None);
    assert_eq!(node_under(&layout, 520., 10.).as_deref(), Some("n3"));
    // The panel isn't interactive, and what's in it is.
    assert_eq!(node_under(&layout, 650., 80.), None);
    assert_eq!(node_under(&layout, 620., 20.).as_deref(), Some("n5"));
    assert_eq!(node_under(&layout, 300., 300.), None);
}

#[test]
fn pointer_events_reach_the_engine_and_bubble() {
    let mut layout = buttons_layout();
    let none = [false; 4];
    let origin = Point::from((0., 0.));

    let hit = |layout: &Layout<TestWindow>, x, y| {
        let output = layout.active_output().unwrap();
        layout.node_under(output, Point::from((x, y)))
    };

    // Entering a node, and moving on it.
    let far = hit(&layout, 520., 10.);
    layout.node_pointer_moved(far.as_ref(), none);
    assert_eq!(
        node_log(),
        serde_json::json!([
            ["far", "pointerenter", 0, 520, 10, false, 0],
            ["far", "pointermove", 0, 520, 10, false, 0],
        ])
    );

    // Moving to another one leaves the first.
    let inner = hit(&layout, 620., 20.);
    layout.node_pointer_moved(inner.as_ref(), none);
    assert_eq!(
        node_log().as_array().unwrap()[2..],
        [
            serde_json::json!(["far", "pointerleave", 0, 620, 20, false, 0]),
            serde_json::json!(["inner", "pointerenter", 0, 620, 20, false, 0]),
            serde_json::json!(["inner", "pointermove", 0, 620, 20, false, 0]),
        ]
    );

    // A click goes to the node, with its button and the modifiers, and bubbles to its parent.
    let before = node_log().as_array().unwrap().len();
    let pos = Point::from((620., 20.));
    layout.node_pointer_event("n5", "pointerdown", pos, 1, none, origin);
    layout.node_pointer_event("n5", "pointerup", pos, 1, none, origin);
    layout.node_pointer_event("n5", "click", pos, 1, [false, true, false, false], origin);
    layout.node_pointer_event("n5", "wheel", pos, 0, none, Point::from((0., 15.)));
    assert_eq!(
        node_log().as_array().unwrap()[before..],
        [
            serde_json::json!(["inner", "pointerdown", 1, 620, 20, false, 0]),
            serde_json::json!(["inner", "pointerup", 1, 620, 20, false, 0]),
            serde_json::json!(["inner", "click", 1, 620, 20, true, 0]),
            serde_json::json!(["panel", "click", true]),
            serde_json::json!(["inner", "wheel", 0, 620, 20, false, 15]),
        ]
    );

    // The pointer leaving all nodes leaves the one it was on, and nothing else.
    let before = node_log().as_array().unwrap().len();
    layout.node_pointer_moved(None, none);
    assert_eq!(
        node_log().as_array().unwrap()[before..],
        [serde_json::json!([
            "inner",
            "pointerleave",
            0,
            620,
            20,
            false,
            0
        ])]
    );
    layout.node_pointer_moved(None, none);
    assert_eq!(node_log().as_array().unwrap().len(), before + 1);
}

#[test]
fn a_window_covering_a_node_leaves_the_pointer_to_the_window() {
    let mut layout = buttons_layout();
    let none = [false; 4];

    // On the node above the window, then on the window where the node below it is.
    let output = layout.active_output().unwrap().clone();
    let hit = layout.node_under(&output, Point::from((75., 75.)));
    assert_eq!(hit.as_ref().map(|hit| hit.node.as_str()), Some("n2"));
    layout.node_pointer_moved(hit.as_ref(), none);

    let covered = layout.node_under(&output, Point::from((10., 10.)));
    assert!(covered.is_none());
    layout.node_pointer_moved(covered.as_ref(), none);

    let log = node_log();
    let events: Vec<_> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry[0].as_str().unwrap(), entry[1].as_str().unwrap()))
        .collect();
    assert_eq!(
        events,
        [
            ("above", "pointerenter"),
            ("above", "pointermove"),
            ("above", "pointerleave"),
        ]
    );
}

#[test]
fn what_is_drawn_on_a_window_moves_with_it_to_another_workspace() {
    let source = r##"
    export const meta = { api: 2, name: "badges" };
    export default function create(bento) {
        let badge;
        bento.addEventListener("windowadd", (e) => {
            const win = e.window;
            win.place({ x: 0, y: 0, w: 100, h: 100 });
            win.focus();
            badge = bento.createNode("box", { rect: { x: 0, y: 0, w: 10, h: 10 } });
            win.node.append(badge);
            win.addEventListener("move", () => badge.set({ opacity: 0.5 }));
        });
    }
    "##;
    let mut ops = vec![
        Op::AddOutput(1),
        add_window(1),
        Op::MoveWindowToWorkspace {
            window_id: Some(1),
            workspace_idx: 1,
        },
    ];
    ops.extend(settle());
    let layout = check_ops_with_options(options_for_source("badges", source), ops);

    let (_, _, ws) = layout
        .workspaces()
        .find(|(_, _, ws)| ws.scrolling().has_window(&1))
        .unwrap();
    let engine_id = ws.scrolling().engine_id_of(&1).unwrap();
    let tree = ws.scrolling().tree();
    assert_eq!(
        tree.path("n1"),
        [
            String::from("n1"),
            format!("w{engine_id}"),
            tree.root_id().to_owned()
        ]
    );
    // The layout's change to the node went to the tree it's in now.
    assert_eq!(tree.drawn("n1").unwrap().opacity, 0.5);

    for (_, _, other) in layout
        .workspaces()
        .filter(|(_, _, other)| other.id() != ws.id())
    {
        assert!(other.scrolling().tree().window_order().is_empty());
        assert!(!other.scrolling().tree().contains("n1"));
    }
}

/// An engine that places windows side by side, 100 wide, groups on request, and tells what it
/// saw through `bento.exposeState`. Windows go by the order the engine saw them.
const GROUPER: &str = r#"
export const meta = {
    api: 2,
    name: "grouper",
    actions: {
        "group-all": { description: "Groups every window." },
        "group-first": { description: "Groups the first two windows, with the second one active." },
        "dissolve": { description: "Dissolves the first group." },
        "mark": { description: "Logs the window it's for." },
    },
};
export default function create(bento) {
    const log = [];
    const seen = new Map();
    const n = (win) => seen.get(win.id);
    const ids = (group) => [group.windows.map(n), n(group.active)];
    bento.exposeState(() => ({ groups: bento.groups.map(ids), log }));
    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        seen.set(win.id, seen.size + 1);
        const x = (win.workspace.windows.length - 1) * 110;
        win.place({ x, y: 0, w: 100, h: 100 });
        win.focus();
    });
    bento.addEventListener("groupadd", (e) => {
        log.push(["groupadd", ...ids(e.group)]);
        e.group.addEventListener("change", (c) => log.push(["change", ...ids(c.target)]));
        e.group.addEventListener("remove", () => log.push(["remove"]));
    });
    bento.addEventListener("action", (e) => {
        if (e.name === "group-all") {
            bento.createGroup(bento.windows);
        } else if (e.name === "group-first") {
            bento.createGroup(bento.windows.slice(0, 2), bento.windows[1]);
        } else if (e.name === "dissolve") {
            bento.groups[0].dissolve();
        } else if (e.name === "mark") {
            log.push(["mark", e.window ? n(e.window) : null]);
        }
    });
}
"#;

/// The groups of a layout as its windows' ids, in the order they joined, and the active window.
fn groups_of(layout: &Layout<TestWindow>) -> Vec<(Vec<usize>, usize)> {
    layout
        .window_groups()
        .iter()
        .map(|group| {
            let windows = group.windows.iter().map(|win| *win.id()).collect();
            (windows, *group.active.id())
        })
        .collect()
}

fn three_windows() -> [Op; 4] {
    [
        Op::AddOutput(1),
        add_window(1),
        add_window(2),
        add_window(3),
    ]
}

#[test]
fn groups_made_by_the_engine_are_bento_state() {
    let mut ops = three_windows().to_vec();
    ops.push(Op::LayoutAction("group-all", vec![], None));
    let layout = check_ops_with_options(options_for_source("groups-engine", GROUPER), ops);

    assert_eq!(groups_of(&layout), [(vec![1, 2, 3], 1)]);
    // The engine sees the group it made as bento's, announced once.
    let state = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(state["groups"], serde_json::json!([[[1, 2, 3], 1]]));
    assert_eq!(
        state["log"],
        serde_json::json!([["groupadd", [1, 2, 3], 1]])
    );
}

#[test]
fn native_group_actions_work_under_any_engine() {
    use crate::layout::groups::Direction;

    let mut ops = three_windows().to_vec();
    // 3 has focus: it groups with the window to its left, and is active.
    ops.push(Op::GroupWindow(Direction::Left));
    let mut layout = check_ops_with_options(options_for_source("groups-native", GROUPER), ops);
    assert_eq!(groups_of(&layout), [(vec![2, 3], 3)]);

    // 1 groups with the nearest window to its right, and joins its group.
    check_ops_on_layout(
        &mut layout,
        [Op::FocusWindow(1), Op::GroupWindow(Direction::Right)],
    );
    assert_eq!(groups_of(&layout), [(vec![2, 3, 1], 1)]);

    // Nothing is above it.
    check_ops_on_layout(&mut layout, [Op::GroupWindow(Direction::Up)]);
    assert_eq!(groups_of(&layout), [(vec![2, 3, 1], 1)]);

    // Ungrouped, the next window in the order is active.
    check_ops_on_layout(&mut layout, [Op::UngroupWindow]);
    assert_eq!(groups_of(&layout), [(vec![2, 3], 3)]);

    check_ops_on_layout(&mut layout, [Op::UngroupWindow]);
    assert_eq!(groups_of(&layout), [(vec![2, 3], 3)]);
    check_ops_on_layout(&mut layout, [Op::FocusWindow(3), Op::UngroupWindow]);
    assert_eq!(groups_of(&layout), []);

    // The engine heard about all of it.
    let state = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(state["groups"], serde_json::json!([]));
    assert_eq!(
        state["log"],
        serde_json::json!([
            ["groupadd", [2, 3], 3],
            ["change", [2, 3, 1], 1],
            ["change", [2, 3], 3],
            ["remove"],
        ])
    );
}

#[test]
fn a_closing_window_leaves_its_group() {
    let mut ops = three_windows().to_vec();
    ops.push(Op::LayoutAction("group-all", vec![], None));
    ops.push(Op::CloseWindow(2));
    ops.extend(settle());
    let mut layout = check_ops_with_options(options_for_source("groups-close", GROUPER), ops);
    assert_eq!(groups_of(&layout), [(vec![1, 3], 1)]);

    let mut ops = vec![Op::CloseWindow(1)];
    ops.extend(settle());
    check_ops_on_layout(&mut layout, ops);
    // Two windows made a group, and one is left.
    assert_eq!(groups_of(&layout), []);

    let state = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(state["groups"], serde_json::json!([]));
}

#[test]
fn a_window_that_floats_leaves_its_group() {
    let mut ops = three_windows().to_vec();
    ops.push(Op::LayoutAction("group-all", vec![], None));
    ops.push(Op::ToggleWindowFloating { id: Some(2) });
    ops.extend(settle());
    let layout = check_ops_with_options(options_for_source("groups-float", GROUPER), ops);

    assert!(layout.active_workspace().unwrap().is_floating(&2));
    assert_eq!(groups_of(&layout), [(vec![1, 3], 1)]);
}

#[test]
fn the_engine_can_dissolve_a_group() {
    let mut ops = three_windows().to_vec();
    ops.push(Op::LayoutAction("group-first", vec![], None));
    let mut layout = check_ops_with_options(options_for_source("groups-dissolve", GROUPER), ops);
    assert_eq!(groups_of(&layout), [(vec![1, 2], 2)]);

    check_ops_on_layout(&mut layout, [Op::LayoutAction("dissolve", vec![], None)]);
    assert_eq!(groups_of(&layout), []);

    let state = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(
        state["log"],
        serde_json::json!([["groupadd", [1, 2], 2], ["remove"]])
    );
}

#[test]
fn an_engine_action_can_be_for_another_window_than_the_focused_one() {
    let mut ops = three_windows().to_vec();
    ops.push(Op::LayoutAction("mark", vec![], None));
    ops.push(Op::LayoutAction("mark", vec![], Some(1)));
    let layout = check_ops_with_options(options_for_source("groups-target", GROUPER), ops);
    drop(layout);

    let state = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(state["log"], serde_json::json!([["mark", 3], ["mark", 1]]));
}

#[test]
fn a_move_off_a_workspace_that_goes_away_reaches_the_engine() {
    // Window 1 is alone on the first workspace, which isn't shown, so moving it away empties
    // the workspace, and bento removes it in the same call.
    let ops = [
        Op::AddOutput(1),
        add_window(1),
        Op::FocusWorkspaceDown,
        Op::CompleteAnimations,
        add_window(2),
        Op::MoveWindowToWorkspace {
            window_id: Some(1),
            workspace_idx: 2,
        },
    ];
    let layout = check_ops_with_options(options_for_source("gone", RECORDER), ops);
    drop(layout);

    let state = crate::layout::tiling::engine::exposed_state().unwrap();
    let log = state["log"].as_array().unwrap();
    assert_eq!(log[2][0], "move", "{log:?}");
    assert_eq!(log[2][1], 1, "{log:?}");
    // The engine knows where window 1 is.
    let windows = state["windows"].as_array().unwrap();
    assert!(windows.iter().any(|w| w[0] == 1), "{windows:?}");
}

#[test]
fn an_engine_that_throws_while_it_starts_falls_back() {
    let source = r#"
        export const meta = { api: 2, name: "broken" };
        export default function create(bento) {
            throw new Error("no");
        }
    "#;
    let ops = [Op::AddOutput(1), add_window(1)];
    let layout = check_ops_with_options(options_for_source("broken", source), ops);
    drop(layout);
    assert_eq!(crate::layout::tiling::engine::name(), "fallback");
}

#[test]
fn an_engine_that_keeps_running_out_of_time_falls_back() {
    let source = r#"
        export const meta = { api: 2, name: "stuck" };
        export default function create(bento) {
            bento.addEventListener("windowadd", () => {
                for (;;) {}
            });
        }
    "#;
    let ops = [
        Op::AddOutput(1),
        add_window(1),
        add_window(2),
        add_window(3),
    ];
    let layout = check_ops_with_options(options_for_source("stuck", source), ops);
    drop(layout);
    assert_eq!(crate::layout::tiling::engine::name(), "fallback");
}

#[test]
fn a_call_kept_waiting_by_a_busy_machine_doesnt_start_the_engine_over() {
    // Off the CPU for longer than a call may take, then busy long enough to be timed.
    let source = r#"
        export const meta = {
            api: 2,
            name: "waiting",
            actions: { "wait": { description: "Wait." } },
        };
        export default function create(bento) {
            const log = [];
            bento.exposeState(() => log);
            bento.addEventListener("windowadd", () => log.push("windowadd"));
            bento.addEventListener("action", () => {
                sleep(400);
                for (let i = 0; i < 200000; i++) {}
                log.push("waited");
            });
        }
    "#;
    let ops = [Op::AddOutput(1), add_window(1), action("wait")];
    let layout = check_ops_with_options(options_for_source("waiting", source), ops);
    drop(layout);
    assert_eq!(engine_state(), serde_json::json!(["windowadd", "waited"]));
}

/// An engine that logs swipes and resizes, and takes every resize.
const GESTURES: &str = r#"
export const meta = { api: 2, name: "gestures" };
export default function create(bento) {
    const log = [];
    bento.exposeState(() => log);
    const watch = (ws) => {
        for (const type of ["swipebegin", "swipeend"]) {
            ws.addEventListener(type, () => log.push(type));
        }
    };
    bento.monitors.forEach((m) => m.workspaces.forEach(watch));
    bento.addEventListener("workspaceadd", (e) => watch(e.workspace));
    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        win.place({ x: 0, y: 0, w: 100, h: 100 });
        win.focus();
        win.addEventListener("resizebegin", () => log.push("resizebegin"));
        win.addEventListener("resizeend", () => log.push("resizeend"));
    });
}
"#;

#[test]
fn a_swipe_that_a_resize_cuts_short_still_ends() {
    let ops = [
        Op::AddOutput(1),
        add_window(1),
        Op::ViewOffsetGestureBegin {
            output_idx: 1,
            workspace_idx: None,
            is_touchpad: true,
        },
        Op::InteractiveResizeBegin {
            window: 1,
            edges: ResizeEdge::RIGHT,
        },
    ];
    let layout = check_ops_with_options(options_for_source("swipes", GESTURES), ops);
    drop(layout);
    let log = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(
        log,
        serde_json::json!(["swipebegin", "swipeend", "resizebegin"])
    );
}

#[test]
fn a_float_request_says_the_size_of_the_window() {
    let source = r#"
        export const meta = { api: 2, name: "sizes", floating: false };
        export default function create(bento) {
            const sizes = [];
            bento.exposeState(() => sizes);
            bento.addEventListener("windowadd", (e) => {
                e.window.place({ x: 0, y: 0, w: 300, h: 200 });
                e.window.addEventListener("floatrequest", (f) => sizes.push(f.size));
            });
        }
    "#;
    let ops = [
        Op::AddOutput(1),
        add_window(1),
        Op::Communicate(1),
        Op::ToggleWindowFloating { id: Some(1) },
    ];
    let layout = check_ops_with_options(options_for_source("sizes", source), ops);
    drop(layout);
    let sizes = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(sizes, serde_json::json!([{ "w": 300, "h": 200 }]));
}

/// An engine with a big window drawn at half its size, and a second window beside it. The windows
/// are named by the order they opened.
const SCALED: &str = r#"
export const meta = { api: 2, name: "scaled", floating: false };
export default function create(bento) {
    let count = 0;
    bento.addEventListener("windowadd", (e) => {
        count++;
        if (count === 1) {
            // Scaled around its middle, it's drawn at 100, 100 and 200 × 200.
            e.window.place({ x: 0, y: 0, w: 400, h: 400 });
            e.window.node.set({ transform: { scale: 0.5 } });
        } else {
            e.window.place({ x: 300, y: 0, w: 200, h: 200 });
        }
        e.window.focus();
    });
}
"#;

fn scaled_layout() -> Layout<TestWindow> {
    let mut ops = vec![Op::AddOutput(1), add_window(1), add_window(2)];
    ops.extend(settle());
    check_ops_with_options(options_for_source("scaled", SCALED), ops)
}

/// The id of the window that the app gets the pointer for at a point of the view.
fn window_under(layout: &Layout<TestWindow>, x: f64, y: f64) -> Option<usize> {
    let output = layout.active_output().unwrap();
    layout
        .window_under(output, Point::from((x, y)))
        .map(|(win, _)| win.0.id)
}

#[test]
fn a_window_takes_the_pointer_where_it_is_drawn() {
    let layout = scaled_layout();

    // It was placed at 0, 0 and is 400 × 400, but it's drawn smaller.
    assert_eq!(window_under(&layout, 50., 50.), None);
    assert_eq!(window_under(&layout, 150., 150.), Some(1));
    assert_eq!(window_under(&layout, 290., 290.), Some(1));
    assert_eq!(window_under(&layout, 310., 310.), None);
    // The other window's place is the one that the first overlaps without being drawn there.
    assert_eq!(window_under(&layout, 350., 50.), Some(2));
}

#[test]
fn a_window_is_resized_from_where_its_edges_are_drawn() {
    let layout = scaled_layout();
    let output = layout.active_output().unwrap();
    let edges = |x, y| layout.resize_edges_under(output, Point::from((x, y)));

    // In the thirds of the window as it's drawn, not as it was placed.
    assert_eq!(edges(160., 160.), Some(ResizeEdge::TOP | ResizeEdge::LEFT));
    assert_eq!(
        edges(280., 280.),
        Some(ResizeEdge::BOTTOM | ResizeEdge::RIGHT)
    );
    assert_eq!(edges(200., 200.), Some(ResizeEdge::empty()));
    assert_eq!(edges(50., 50.), None);
}

#[test]
fn a_clip_cuts_off_what_a_window_takes_the_pointer_for() {
    let source = r#"
    export const meta = { api: 2, name: "clipped", floating: false };
    export default function create(bento) {
        bento.addEventListener("windowadd", (e) => {
            e.window.place({ x: 0, y: 0, w: 400, h: 400 });
            const clip = bento.createNode("box", { rect: { x: 0, y: 0, w: 200, h: 400 }, clip: true });
            e.window.workspace.tree.append(clip);
            clip.append(e.window.node);
            e.window.focus();
        });
    }
    "#;
    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    let layout = check_ops_with_options(options_for_source("clipped", source), ops);

    assert_eq!(window_under(&layout, 100., 100.), Some(1));
    assert_eq!(window_under(&layout, 300., 100.), None);
}

/// An engine with two windows and a button between them, which is larger than the upper window.
/// The upper window's input goes where `set-input` says. What the engine gets is exposed as `[who,
/// event, x, y]`.
const LAYERS: &str = r#"
export const meta = {
    api: 2,
    name: "layers",
    floating: false,
    actions: { "set-input": { args: [{ name: "input", type: "choice", choices: ["app", "engine", "none"] }] } },
};
export default function create(bento) {
    const log = [];
    bento.exposeState(() => ({ log }));
    let count = 0;
    let upper;
    bento.addEventListener("windowadd", (e) => {
        count++;
        if (count === 1) {
            e.window.place({ x: 0, y: 0, w: 400, h: 400 });
            const button = bento.createNode("box", { rect: { x: 100, y: 100, w: 250, h: 250 }, interactive: true });
            button.addEventListener("click", (p) => log.push(["button", "click", p.pointer.x, p.pointer.y]));
            e.window.workspace.tree.append(button);
        } else {
            e.window.place({ x: 100, y: 100, w: 200, h: 200 });
            upper = e.window;
            e.window.node.addEventListener("click", (p) => log.push(["window", "click", p.pointer.x, p.pointer.y]));
        }
        e.window.focus();
    });
    bento.addEventListener("action", (e) => upper.node.set({ input: e.args[0] }));
}
"#;

fn set_input(layout: &mut Layout<TestWindow>, input: &str) {
    let arg = niri_config::TilingOption::String(String::from(input));
    check_ops_on_layout(layout, [Op::LayoutAction("set-input", vec![arg], None)]);
}

fn layers_layout() -> Layout<TestWindow> {
    let mut ops = vec![Op::AddOutput(1), add_window(1), add_window(2)];
    ops.extend(settle());
    check_ops_with_options(options_for_source("layers", LAYERS), ops)
}

#[test]
fn a_window_with_app_input_takes_the_pointer_from_what_is_below() {
    let layout = layers_layout();

    // The upper window is above the button, and the button is above the lower window.
    assert_eq!(window_under(&layout, 150., 150.), Some(2));
    assert_eq!(node_under(&layout, 150., 150.), None);
    assert_eq!(node_under(&layout, 320., 320.).as_deref(), Some("n1"));
    assert_eq!(window_under(&layout, 50., 50.), Some(1));
}

#[test]
fn a_window_with_no_input_leaves_the_pointer_to_what_is_below() {
    let mut layout = layers_layout();
    set_input(&mut layout, "none");

    // The button is below the window, and gets the pointer.
    assert_eq!(node_under(&layout, 150., 150.).as_deref(), Some("n1"));
    // The window below the button is where the window would have been.
    assert_eq!(window_under(&layout, 150., 150.), Some(1));
    assert_eq!(window_under(&layout, 50., 50.), Some(1));
    assert_eq!(node_under(&layout, 50., 50.), None);
}

#[test]
fn a_window_with_engine_input_is_a_node_and_the_app_gets_nothing() {
    let mut layout = layers_layout();
    set_input(&mut layout, "engine");
    let upper = layout
        .active_workspace()
        .unwrap()
        .scrolling()
        .engine_id_of(&2)
        .unwrap();
    let upper = format!("w{upper}");

    assert_eq!(
        node_under(&layout, 150., 150.).as_deref(),
        Some(upper.as_str())
    );
    // Neither it nor the window below it gets the pointer for the app there.
    assert_eq!(window_under(&layout, 150., 150.), None);
    // Where it isn't, what's there gets it.
    assert_eq!(node_under(&layout, 320., 320.).as_deref(), Some("n1"));
    assert_eq!(window_under(&layout, 50., 50.), Some(1));

    // Its events reach the engine as the window node's own.
    let none = [false; 4];
    let output = layout.active_output().unwrap().clone();
    let hit = layout.node_under(&output, Point::from((150., 150.)));
    layout.node_pointer_moved(hit.as_ref(), none);
    let pos = Point::from((150., 150.));
    layout.node_pointer_event(&upper, "click", pos, 1, none, Point::from((0., 0.)));
    assert_eq!(
        node_log(),
        serde_json::json!([["window", "click", 150, 150]])
    );

    // The pointer leaving it is told like it is for any node.
    layout.node_pointer_moved(None, none);
}

/// An engine with a window and a button, which `zoom` zooms the camera to, with the camera's
/// position at `x`.
const ZOOMING: &str = r#"
export const meta = {
    api: 2,
    name: "zooming",
    floating: false,
    actions: {
        zoom: { args: [{ name: "zoom", type: "number" }, { name: "x", type: "number" }, { name: "animate", type: "boolean", default: false }] },
    },
};
export default function create(bento) {
    bento.addEventListener("windowadd", (e) => {
        e.window.place({ x: 200, y: 100, w: 200, h: 200 });
        const button = bento.createNode("box", { rect: { x: 600, y: 400, w: 100, h: 100 }, interactive: true });
        e.window.workspace.tree.append(button);
        e.window.focus();
    });
    bento.addEventListener("action", (e) => {
        const [zoom, x, animate] = e.args;
        e.window.workspace.camera.move({ zoom, x }, { animate });
    });
}
"#;

fn zoom_to(layout: &mut Layout<TestWindow>, zoom: f64, x: f64, animate: bool) {
    use niri_config::TilingOption::{Bool, Number};
    let args = vec![Number(zoom), Number(x), Bool(animate)];
    check_ops_on_layout(layout, [Op::LayoutAction("zoom", args, None)]);
}

fn zooming_layout() -> Layout<TestWindow> {
    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    check_ops_with_options(options_for_source("zooming", ZOOMING), ops)
}

#[test]
fn pointer_input_lands_where_a_zoomed_canvas_is_drawn() {
    let mut layout = zooming_layout();
    zoom_to(&mut layout, 0.5, 100., false);
    let output = layout.active_output().unwrap().clone();

    // The window is at 200, 100 on the canvas, which has the camera at 100, 0 and is drawn half
    // as large: at 50, 50 and 100 × 100.
    assert_eq!(window_under(&layout, 100., 100.), Some(1));
    assert_eq!(window_under(&layout, 60., 60.), Some(1));
    assert_eq!(window_under(&layout, 160., 100.), None);
    // Where it is on the canvas when it isn't zoomed.
    assert_eq!(window_under(&layout, 250., 150.), None);

    // The button is at 600, 400 on the canvas: drawn at 250, 200 and 50 × 50.
    assert_eq!(node_under(&layout, 260., 210.).as_deref(), Some("n1"));
    assert_eq!(node_under(&layout, 300., 210.), None);
    let hit = layout
        .node_under(&output, Point::from((260., 210.)))
        .unwrap();
    // The pointer is at 620, 420 on the canvas.
    assert_eq!(hit.pos, Point::from((620., 420.)));

    // Resizing, and so everything else that asks which window is there, is where it's drawn.
    assert_eq!(
        layout.resize_edges_under(&output, Point::from((60., 60.))),
        Some(ResizeEdge::TOP | ResizeEdge::LEFT)
    );
}

#[test]
fn zooming_back_puts_pointer_input_where_the_canvas_is() {
    let mut layout = zooming_layout();
    zoom_to(&mut layout, 0.5, 100., false);
    zoom_to(&mut layout, 1., 0., false);

    assert_eq!(window_under(&layout, 250., 150.), Some(1));
    assert_eq!(window_under(&layout, 60., 60.), None);
    assert_eq!(node_under(&layout, 650., 450.).as_deref(), Some("n1"));
}

#[test]
fn a_zoom_move_animates_like_a_camera_move() {
    let mut layout = zooming_layout();
    let output = layout.active_output().unwrap().clone();
    let zoom =
        |layout: &Layout<TestWindow>| layout.active_workspace().unwrap().scrolling().camera_zoom();
    assert_eq!(zoom(&layout), 1.);

    zoom_to(&mut layout, 2., 0., true);
    // It's on its way: still drawn as it was, and the layout runs animations.
    assert_eq!(zoom(&layout), 1.);
    assert!(layout.are_animations_ongoing(Some(&output)));

    check_ops_on_layout(&mut layout, [Op::CompleteAnimations]);
    assert_eq!(zoom(&layout), 2.);
    assert!(!layout.are_animations_ongoing(Some(&output)));
}

#[test]
fn bento_keeps_the_zoom_in_a_sane_range() {
    let mut layout = zooming_layout();
    let zoom =
        |layout: &Layout<TestWindow>| layout.active_workspace().unwrap().scrolling().camera_zoom();

    zoom_to(&mut layout, 1e-6, 0., false);
    assert_eq!(zoom(&layout), 0.01);
    zoom_to(&mut layout, 1e6, 0., false);
    assert_eq!(zoom(&layout), 100.);
}

/// An engine that draws a title bar node, n1, on the first window, whose press begins a move with
/// the left button and a resize from the right edge with the right one. It tells what it sees of
/// the window, and what its press began.
const TITLE_BARS: &str = r#"
export const meta = { api: 2, name: "title-bars", floating: false };
export default function create(bento) {
    const log = [];
    bento.exposeState(() => log);
    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        log.push(["windowadd", e.reason, win.decorations.shadow]);
        win.place({ x: 0, y: 0, w: 200, h: 100 });
        win.focus();
        // Something to tell that the window stays as the engine left it.
        win.setDecorations({ shadow: false });
        for (const type of ["remove", "resizebegin", "resizeupdate", "resizeend", "dragstart", "dragend"]) {
            win.addEventListener(type, (r) => log.push([type, r.reason ?? r.dropped ?? null]));
        }
        const bar = bento.createNode("box", { rect: { x: 0, y: 0, w: 200, h: 20 }, interactive: true });
        win.workspace.tree.append(bar);
        bar.addEventListener("pointerdown", (p) => {
            const began = p.button === 1 ? win.beginMove() : win.beginResize({ right: true });
            log.push(["pointerdown", p.button, began]);
        });
    });
}
"#;

fn press(layout: &mut Layout<TestWindow>, button: u8) {
    layout.node_pointer_event(
        "n1",
        "pointerdown",
        Point::from((10., 10.)),
        button,
        [false; 4],
        Point::from((0., 0.)),
    );
}

#[test]
fn a_press_on_a_node_can_begin_a_move_that_the_engine_sees_like_any() {
    use crate::layout::tiling::host::NodeGrab;

    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    let mut layout = check_ops_with_options(options_for_source("title-move", TITLE_BARS), ops);

    press(&mut layout, 1);
    assert_eq!(layout.take_node_grab(), Some(NodeGrab::Move(1)));
    // The input code takes it once.
    assert_eq!(layout.take_node_grab(), None);

    // The input code starts bento's move, which the engine hears about as for any other.
    let mut ops = vec![
        Op::InteractiveMoveBegin {
            window: 1,
            output_idx: 1,
            px: 10.,
            py: 10.,
        },
        Op::InteractiveMoveUpdate {
            window: 1,
            output_idx: 1,
            px: 310.,
            py: 10.,
        },
        Op::InteractiveMoveEnd { window: 1 },
    ];
    ops.extend(settle());
    check_ops_on_layout(&mut layout, ops);
    drop(layout);

    // The window stayed the engine's, which heard the drag begin and end with a drop.
    let log = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(
        log.as_array().unwrap()[..],
        [
            serde_json::json!(["windowadd", "open", true]),
            serde_json::json!(["pointerdown", 1, true]),
            serde_json::json!(["dragstart", null]),
            serde_json::json!(["dragend", true]),
        ]
    );
}

#[test]
fn a_press_on_a_node_can_begin_a_resize_that_the_engine_sees_like_any() {
    use crate::layout::tiling::host::NodeGrab;

    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    let mut layout = check_ops_with_options(options_for_source("title-resize", TITLE_BARS), ops);

    press(&mut layout, 3);
    assert_eq!(
        layout.take_node_grab(),
        Some(NodeGrab::Resize {
            window: 1,
            edges: ResizeEdge::RIGHT
        })
    );

    let mut ops = vec![
        Op::InteractiveResizeBegin {
            window: 1,
            edges: ResizeEdge::RIGHT,
        },
        Op::InteractiveResizeUpdate {
            window: 1,
            dx: 12.,
            dy: 0.,
        },
        Op::InteractiveResizeEnd { window: 1 },
    ];
    ops.extend(settle());
    check_ops_on_layout(&mut layout, ops);
    drop(layout);

    let log = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(
        log.as_array().unwrap()[1..],
        [
            serde_json::json!(["pointerdown", 3, true]),
            serde_json::json!(["resizebegin", null]),
            serde_json::json!(["resizeupdate", null]),
            serde_json::json!(["resizeend", null]),
        ]
    );
}

#[test]
fn only_a_press_can_begin_a_move_or_resize() {
    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    let mut layout = check_ops_with_options(options_for_source("title-other", TITLE_BARS), ops);

    // The engine's listeners only begin one from a press.
    let at = Point::from((10., 10.));
    for event in ["pointerup", "click", "pointermove"] {
        layout.node_pointer_event("n1", event, at, 1, [false; 4], Point::from((0., 0.)));
        assert_eq!(layout.take_node_grab(), None);
    }

    // A grab that nobody took isn't left for a later press to find.
    press(&mut layout, 1);
    layout.node_pointer_event(
        "n99",
        "pointerdown",
        at,
        1,
        [false; 4],
        Point::from((0., 0.)),
    );
    assert_eq!(layout.take_node_grab(), None);
}

/// An engine that places windows 300 × 200 and has actions that turn decorations off and on.
const DECORATED: &str = r#"
export const meta = {
    api: 2,
    name: "decorated",
    floating: false,
    actions: { plain: {}, dressed: {}, "no-border": {} },
};
export default function create(bento) {
    const log = [];
    bento.exposeState(() => log);
    bento.addEventListener("windowadd", (e) => {
        e.window.place({ x: 0, y: 0, w: 300, h: 200 });
        e.window.focus();
        log.push(["windowadd", e.window.borders.w]);
    });
    bento.addEventListener("action", (e) => {
        const win = e.window;
        if (e.name === "plain") win.setDecorations({ focusRing: false, shadow: false });
        if (e.name === "dressed") win.setDecorations({ border: true, focusRing: true, shadow: true });
        if (e.name === "no-border") win.setDecorations({ border: false });
        log.push([e.name, win.borders.w]);
    });
}
"#;

/// The window size and the tile size of the first window, and whether its border, focus ring and
/// shadow are drawn.
fn window_and_tile(
    layout: &Layout<TestWindow>,
) -> (Size<f64, Logical>, Size<f64, Logical>, [bool; 3]) {
    let ws = layout.active_workspace().unwrap();
    let tile = ws.tiles_with_render_positions().next().unwrap().0;
    let decorations = [
        !tile.border().is_off(),
        !tile.focus_ring().is_off(),
        tile.decorations.shadow,
    ];
    (tile.window_size(), tile.tile_size(), decorations)
}

#[test]
fn a_window_without_a_border_gets_the_whole_rect() {
    let mut options = options_for_source("decorated", DECORATED);
    options.layout.border.off = false;
    options.layout.border.width = 4.;

    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    let mut layout = check_ops_with_options(options, ops);

    // The border is in the rect that the engine placed, so the window is smaller than it.
    let (window, tile, drawn) = window_and_tile(&layout);
    assert_eq!(
        (window, tile),
        (Size::from((292., 192.)), Size::from((300., 200.)))
    );
    assert_eq!(drawn, [true, true, true]);

    // Without it the window takes the rect, though the engine places nothing again.
    let mut ops = vec![Op::LayoutAction("no-border", vec![], None)];
    ops.extend(settle());
    check_ops_on_layout(&mut layout, ops);
    let (window, tile, drawn) = window_and_tile(&layout);
    assert_eq!(
        (window, tile),
        (Size::from((300., 200.)), Size::from((300., 200.)))
    );
    assert_eq!(drawn, [false, true, true]);

    // And with it back, the window leaves room for it again.
    let mut ops = vec![Op::LayoutAction("dressed", vec![], None)];
    ops.extend(settle());
    check_ops_on_layout(&mut layout, ops);
    let (window, tile, drawn) = window_and_tile(&layout);
    assert_eq!(
        (window, tile),
        (Size::from((292., 192.)), Size::from((300., 200.)))
    );
    assert_eq!(drawn, [true, true, true]);
    drop(layout);

    // The engine saw the border go and come back.
    let log = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(
        log,
        serde_json::json!([["windowadd", 8], ["no-border", 0], ["dressed", 8]])
    );
}

#[test]
fn the_focus_ring_and_shadow_can_be_turned_off_on_their_own() {
    let mut options = options_for_source("plain", DECORATED);
    options.layout.border.off = false;

    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    let mut layout = check_ops_with_options(options, ops);
    assert_eq!(window_and_tile(&layout).2, [true, true, true]);

    let mut ops = vec![Op::LayoutAction("plain", vec![], None)];
    ops.extend(settle());
    check_ops_on_layout(&mut layout, ops);
    // The border is still there, and so is the window's room for it.
    let (window, tile, drawn) = window_and_tile(&layout);
    assert_eq!(drawn, [true, false, false]);
    assert_eq!(
        (window, tile),
        (Size::from((292., 192.)), Size::from((300., 200.)))
    );
}

/// An engine that places two windows apart, and moves them 300 px to the right with an action. The
/// first one's node has a `rect` transition.
const SLIDERS: &str = r#"
export const meta = { api: 2, name: "sliders", floating: false, actions: { slide: {} } };
export default function create(bento) {
    let count = 0;
    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        win.place({ x: count * 400, y: 0, w: 200, h: 100 });
        win.focus();
        if (count++ === 0) {
            win.node.set({ transitions: { rect: { duration: 1000, curve: "linear" } } });
        }
    });
    bento.addEventListener("action", () => {
        for (const win of bento.windows) {
            win.place({ ...win.rect, x: win.rect.x + 300 });
        }
    });
}
"#;

#[test]
fn a_window_node_with_a_rect_transition_moves_as_it_says() {
    // Windows would move instantly, if their nodes didn't say otherwise.
    let mut options = options_for_source("sliders", SLIDERS);
    options.animations.window_movement.0.off = true;

    let mut ops = vec![Op::AddOutput(1), add_window(1), add_window(2)];
    ops.extend(settle());
    let mut layout = check_ops_with_options(options, ops);

    check_ops_on_layout(
        &mut layout,
        [
            Op::LayoutAction("slide", vec![], None),
            Op::AdvanceAnimations { msec_delta: 500 },
        ],
    );

    let ws = layout.active_workspace().unwrap();
    let offset = |id: usize| {
        ws.tiles_with_render_positions()
            .map(|(tile, _, _)| tile)
            .find(|tile| tile.window().0.id == id)
            .unwrap()
            .render_offset()
    };
    // Half a second into the first window's second, it's halfway from where it was. The second
    // window's node says nothing, so it moved as the configuration says, at once.
    assert!((offset(1).x + 150.).abs() < 1e-6, "{:?}", offset(1));
    assert_eq!(offset(2), Point::from((0., 0.)));
}

use crate::layout::tiling::host::{EngineKey, KeyboardOwner, KeyboardRelease, TimerRequest};

/// An engine that starts and clears timers, takes and gives back the keyboard, and logs what it
/// hears of them.
const KEYBOARD: &str = r#"
export const meta = {
    api: 2,
    name: "keyboard",
    floating: false,
    actions: {
        "take-keys": {},
        "give-keys": {},
        "prevent-escape": {},
        "start-timer": {
            args: [{ name: "ms", type: "number" }, { name: "label", type: "string" }],
        },
        "stop-timer": { args: [{ name: "label", type: "string" }] },
        "flood-timers": {},
        say: { args: [{ name: "text", type: "string" }] },
    },
};
export default function create(bento) {
    const log = [];
    const timers = new Map();
    let prevent = false;
    const held = (mods) => Object.keys(mods).filter((name) => mods[name]).join("+");
    bento.exposeState(() => ({ log, grabbed: bento.keyboardGrabbed }));
    bento.addEventListener("action", (e) => {
        const [first, second] = e.args;
        switch (e.name) {
            case "take-keys":
                log.push(["take", bento.grabKeyboard()]);
                break;
            case "give-keys":
                bento.releaseKeyboard();
                break;
            case "prevent-escape":
                prevent = true;
                break;
            case "start-timer":
                timers.set(second, bento.setTimeout(() => log.push(["timer", second]), first));
                break;
            case "stop-timer":
                bento.clearTimeout(timers.get(first));
                break;
            case "say":
                bento.announce(first);
                break;
            case "flood-timers":
                for (let i = 0; i < 1000; i++) {
                    try {
                        bento.setTimeout(() => {}, 1);
                    } catch (error) {
                        break;
                    }
                }
                break;
        }
    });
    for (const type of ["keydown", "keyup"]) {
        bento.addEventListener(type, (e) => {
            const action = e.action === null ? [] : [e.action.name, e.action.args];
            log.push([type, e.key, e.text, held(e.modifiers), e.repeat, ...action]);
            if (prevent && type === "keydown" && e.key === "Escape") e.preventDefault();
        });
    }
    bento.addEventListener("keyboardrelease", (e) => log.push(["keyboardrelease", e.reason]));
    bento.addEventListener("dndstart", () => log.push(["dndstart"]));
    bento.addEventListener("dndmove", (e) => log.push(["dndmove", e.workspace?.id ?? null, e.pointer]));
    bento.addEventListener("dndend", () => log.push(["dndend"]));
    bento.addEventListener("modifierschange", (e) =>
        log.push(["modifierschange", held(e.modifiers), held(bento.modifiers)]),
    );
}
"#;

fn engine_action(name: &'static str, args: Vec<niri_config::TilingOption>) -> Op {
    Op::LayoutAction(name, args, None)
}

fn start_timer(ms: f64, label: &str) -> Op {
    engine_action(
        "start-timer",
        vec![
            niri_config::TilingOption::Number(ms),
            niri_config::TilingOption::String(label.to_owned()),
        ],
    )
}

fn stop_timer(label: &str) -> Op {
    engine_action(
        "stop-timer",
        vec![niri_config::TilingOption::String(label.to_owned())],
    )
}

fn take_keys() -> Op {
    engine_action("take-keys", vec![])
}

fn give_keys() -> Op {
    engine_action("give-keys", vec![])
}

/// What the keyboard engine heard.
fn heard() -> serde_json::Value {
    crate::layout::tiling::engine::exposed_state().unwrap()["log"].clone()
}

/// A timer request that starts a timer: its instance, id and delay.
fn started(request: &TimerRequest) -> (u64, u64, Duration) {
    match *request {
        TimerRequest::Start {
            instance,
            id,
            delay,
        } => (instance, id, delay),
        other => panic!("expected a timer to start, got {other:?}"),
    }
}

fn key(name: &str, text: &str, pressed: bool) -> EngineKey {
    EngineKey {
        name: name.to_owned(),
        text: text.to_owned(),
        modifiers: [false; 4],
        pressed,
        repeat: false,
        action: None,
    }
}

#[test]
fn engine_timers_are_scheduled_and_come_back_as_events() {
    let ops = [
        Op::AddOutput(1),
        start_timer(50., "a"),
        start_timer(20., "b"),
    ];
    let mut layout = check_ops_with_options(options_for_source("timers", KEYBOARD), ops);

    let requests = layout.take_timer_requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    let (instance, a, delay_a) = started(&requests[0]);
    let (other_instance, b, delay_b) = started(&requests[1]);
    assert_eq!(instance, other_instance);
    assert_eq!(delay_a, Duration::from_millis(50));
    assert_eq!(delay_b, Duration::from_millis(20));
    assert!(layout.take_timer_requests().is_empty());

    // Nothing happens until a timer comes due, and each only once.
    assert_eq!(heard(), serde_json::json!([]));
    layout.fire_engine_timer(instance, b);
    assert_eq!(heard(), serde_json::json!([["timer", "b"]]));
    layout.fire_engine_timer(instance, b);
    layout.fire_engine_timer(instance, a);
    assert_eq!(heard(), serde_json::json!([["timer", "b"], ["timer", "a"]]));
    assert!(layout.take_timer_requests().is_empty());
}

#[test]
fn a_cleared_timer_is_cancelled_and_does_nothing_if_it_comes_due_anyway() {
    let ops = [Op::AddOutput(1), start_timer(50., "a")];
    let mut layout = check_ops_with_options(options_for_source("cleared", KEYBOARD), ops);
    let requests = layout.take_timer_requests();
    let (instance, id, _) = started(&requests[0]);

    check_ops_on_layout(&mut layout, [stop_timer("a")]);
    assert_eq!(
        layout.take_timer_requests(),
        vec![TimerRequest::Cancel { instance, id }]
    );

    layout.fire_engine_timer(instance, id);
    assert_eq!(heard(), serde_json::json!([]));
}

#[test]
fn a_timer_of_another_instance_does_nothing() {
    let ops = [Op::AddOutput(1), start_timer(50., "a")];
    let mut layout = check_ops_with_options(options_for_source("instances", KEYBOARD), ops);
    let requests = layout.take_timer_requests();
    let (instance, id, _) = started(&requests[0]);

    layout.fire_engine_timer(instance + 1, id);
    assert_eq!(heard(), serde_json::json!([]));
    layout.fire_engine_timer(instance, id);
    assert_eq!(heard(), serde_json::json!([["timer", "a"]]));
}

#[test]
fn timers_end_with_the_engine() {
    let ops = [Op::AddOutput(1), start_timer(50., "a")];
    let mut layout = check_ops_with_options(options_for_source("ending", KEYBOARD), ops);
    let requests = layout.take_timer_requests();
    let (instance, id, _) = started(&requests[0]);

    // The engine is replaced, like when its file changes or it fails.
    crate::layout::tiling::engine::fail(String::from("test"));
    layout.fire_engine_timer(instance, id);
    layout.flush_engine();

    // The event loop is told to forget what the old engine started.
    assert_eq!(layout.take_timer_requests(), vec![TimerRequest::CancelAll]);
    // And a late timer of the old engine does nothing to the new one.
    layout.fire_engine_timer(instance, id);
    assert!(layout.take_timer_requests().is_empty());
}

#[test]
fn an_engine_cant_flood_the_event_loop_with_timers() {
    let ops = [Op::AddOutput(1), engine_action("flood-timers", vec![])];
    let mut layout = check_ops_with_options(options_for_source("flood", KEYBOARD), ops);
    let requests = layout.take_timer_requests();
    assert_eq!(requests.len(), 128);
    assert!(requests
        .iter()
        .all(|request| started(request).2 == Duration::from_millis(1)));
}

#[test]
fn the_engine_gets_the_keys_it_holds_the_keyboard_for() {
    let ops = [Op::AddOutput(1)];
    let mut layout = check_ops_with_options(options_for_source("keys", KEYBOARD), ops);

    // Keys it doesn't hold go nowhere near it.
    assert!(!layout.keyboard_grabbed());
    layout.engine_key(key("a", "a", true));
    assert_eq!(heard(), serde_json::json!([]));

    check_ops_on_layout(&mut layout, [take_keys()]);
    assert!(layout.keyboard_grabbed());
    layout.engine_key(key("A", "A", true));
    layout.engine_key(EngineKey {
        repeat: true,
        action: None,
        modifiers: [true, false, false, true],
        ..key("Left", "", true)
    });
    layout.engine_key(key("A", "A", false));
    assert_eq!(
        heard(),
        serde_json::json!([
            ["take", true],
            ["keydown", "A", "A", "", false],
            ["keydown", "Left", "", "shift+super", true],
            ["keyup", "A", "A", "", false],
        ])
    );

    check_ops_on_layout(&mut layout, [give_keys()]);
    assert!(!layout.keyboard_grabbed());
    layout.engine_key(key("b", "b", true));
    assert_eq!(
        heard().as_array().unwrap().last().unwrap(),
        &serde_json::json!(["keyboardrelease", "engine"])
    );
}

#[test]
fn a_held_key_says_which_of_the_engines_actions_its_bind_runs() {
    let ops = [Op::AddOutput(1)];
    let mut layout = check_ops_with_options(options_for_source("key-actions", KEYBOARD), ops);
    check_ops_on_layout(&mut layout, [take_keys()]);

    let label = niri_config::TilingOption::String(String::from("x"));
    layout.engine_key(EngineKey {
        action: Some((String::from("stop-timer"), vec![label])),
        ..key("Tab", "", true)
    });
    // An action that the engine doesn't declare isn't its own.
    layout.engine_key(EngineKey {
        action: Some((String::from("no-such-action"), Vec::new())),
        ..key("j", "j", true)
    });
    assert_eq!(
        heard(),
        serde_json::json!([
            ["take", true],
            ["keydown", "Tab", "", "", false, "stop-timer", ["x"]],
            ["keydown", "j", "j", "", false],
        ])
    );
}

#[test]
fn what_the_engine_announces_is_said_once() {
    let say = engine_action(
        "say",
        vec![niri_config::TilingOption::String(String::from("Firefox"))],
    );
    let ops = [Op::AddOutput(1), say];
    let mut layout = check_ops_with_options(options_for_source("announce", KEYBOARD), ops);
    assert_eq!(
        layout.take_engine_announcement().as_deref(),
        Some("Firefox")
    );
    assert_eq!(layout.take_engine_announcement(), None);
}

const WRITES_SETTINGS: &str = r#"
export const meta = {
    api: 2,
    name: "writes-settings",
    floating: false,
    actions: {
        write: { args: [{ name: "setting", type: "string" }, { name: "value", type: "string" }] },
    },
    settings: {
        remember: { type: "boolean", default: false },
        scope: { type: "choice", choices: ["all", "workspace"], default: "all" },
    },
};
export default function create(bento) {
    bento.addEventListener("action", (e) => bento.setSetting(e.args[0], JSON.parse(e.args[1])));
}
"#;

#[test]
fn the_engine_writes_its_own_settings_to_its_file() {
    use serde_json::json;

    use crate::layout::tiling::engine::write_setting;

    let write = |name: &str, value: &str| {
        engine_action(
            "write",
            vec![
                niri_config::TilingOption::String(name.into()),
                niri_config::TilingOption::String(value.into()),
            ],
        )
    };
    let ops = [
        Op::AddOutput(1),
        write("remember", "true"),
        write("scope", "\"workspace\""),
    ];
    let options = options_for_source("writes-settings", WRITES_SETTINGS);
    let mut layout = check_ops_with_options(options, ops);
    let writes = layout.take_engine_setting_writes();
    assert_eq!(
        writes,
        [
            (String::from("remember"), json!(true)),
            (String::from("scope"), json!("workspace")),
        ]
    );
    assert_eq!(layout.take_engine_setting_writes(), []);

    let dir = std::env::temp_dir().join(format!("bento-engine-writes-{}", std::process::id()));
    let path = dir.join("engines/mine.kdl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    // What the user wrote stays as it is.
    std::fs::write(
        &path,
        "// Mine.\nsettings {\n    remember false // Off.\n}\n",
    )
    .unwrap();
    for (name, value) in writes {
        write_setting(&path, &name, value).unwrap();
    }
    let read = || std::fs::read_to_string(&path).unwrap();
    assert_snapshot!(read(), @r#"
    // Mine.
    settings {
        remember true // Off.
        scope "workspace"
    }
    "#);

    // The default takes it out.
    write_setting(&path, "scope", json!("all")).unwrap();
    write_setting(&path, "remember", serde_json::Value::Null).unwrap();
    assert_snapshot!(read(), @r"
    // Mine.
    settings {
    }
    ");

    // What doesn't fit, or isn't declared, leaves the file as it is.
    let before = read();
    assert!(write_setting(&path, "scope", json!("monitor")).is_err());
    assert!(write_setting(&path, "remember", json!("yes")).is_err());
    assert!(write_setting(&path, "nothing", json!(1)).is_err());
    assert_eq!(read(), before);

    // So does a file with an error.
    std::fs::write(&path, "settings {\n").unwrap();
    assert!(write_setting(&path, "remember", json!(true)).is_err());
    assert_eq!(read(), "settings {\n");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_engine_hears_what_an_app_drags_once_a_frame() {
    let ops = [Op::AddOutput(1)];
    let mut layout = check_ops_with_options(options_for_source("dnd", KEYBOARD), ops);
    let output = layout.outputs().next().unwrap().clone();
    let ws = layout.active_workspace().unwrap().id().get();

    layout.dnd_update(output.clone(), Point::from((10., 20.)));
    layout.dnd_update(output.clone(), Point::from((30., 40.)));
    // Only where it is when the frame is drawn.
    layout.send_drag_move();
    layout.send_drag_move();
    layout.dnd_end();
    assert_eq!(
        heard(),
        serde_json::json!([
            ["dndstart"],
            ["dndmove", ws, { "x": 30, "y": 40 }],
            ["dndend"],
        ])
    );
}

/// An engine that places windows in a corner, and draws a copy of the first one on the other
/// monitor's workspace with `copy-there`.
const COPIER: &str = r#"
export const meta = { api: 2, name: "copier", floating: false, actions: { "copy-there": {} } };
export default function create(bento) {
    bento.addEventListener("windowadd", (e) => {
        e.window.place({ x: 0, y: 0, w: 100, h: 100 });
        e.window.focus();
    });
    bento.addEventListener("action", () => {
        const win = bento.windows[0];
        const other = bento.monitors.find((monitor) => monitor !== win.workspace.monitor);
        const rect = { x: 0, y: 0, w: 50, h: 50 };
        other.activeWorkspace.tree.append(bento.createNode("copy", { window: win, rect }));
    });
}
"#;

#[test]
fn a_copy_on_another_monitor_redraws_with_its_window() {
    let ops = [
        Op::AddOutput(1),
        Op::AddOutput(2),
        add_window(1),
        engine_action("copy-there", vec![]),
    ];
    let layout = check_ops_with_options(options_for_source("copier", COPIER), ops);
    let (here, _) = layout
        .windows()
        .find(|(_, win)| *win.id() == 1)
        .map(|(mon, win)| (mon.unwrap().output.clone(), win))
        .unwrap();
    let copies = layout.outputs_with_copies_of(&1);
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_ne!(copies[0], here);
}

#[test]
fn escape_gives_the_keyboard_back_unless_the_engine_handles_it() {
    let mut layout = check_ops_with_options(
        options_for_source("escape", KEYBOARD),
        [Op::AddOutput(1), take_keys()],
    );
    layout.engine_key(key("Escape", "", true));
    assert!(!layout.keyboard_grabbed());
    assert_eq!(
        heard(),
        serde_json::json!([
            ["take", true],
            ["keydown", "Escape", "", "", false],
            ["keyboardrelease", "escape"],
        ])
    );

    // Only the press ends it, and only for an engine that doesn't prevent its default.
    check_ops_on_layout(
        &mut layout,
        [engine_action("prevent-escape", vec![]), take_keys()],
    );
    layout.engine_key(key("Escape", "", true));
    layout.engine_key(key("Escape", "", false));
    assert!(layout.keyboard_grabbed());
    assert_eq!(heard().as_array().unwrap().len(), 3 + 3);

    check_ops_on_layout(&mut layout, [give_keys()]);
    assert!(!layout.keyboard_grabbed());
}

#[test]
fn a_press_outside_what_the_engine_draws_takes_the_keyboard_back() {
    let mut layout = check_ops_with_options(
        options_for_source("click", KEYBOARD),
        [Op::AddOutput(1), take_keys()],
    );
    layout.release_keyboard(KeyboardRelease::Click);
    assert!(!layout.keyboard_grabbed());
    // It isn't told twice.
    layout.release_keyboard(KeyboardRelease::Click);
    assert_eq!(
        heard(),
        serde_json::json!([["take", true], ["keyboardrelease", "click"]])
    );
}

#[test]
fn the_lock_screen_and_other_focus_take_the_keyboard_back_and_refuse_it() {
    let mut layout = check_ops_with_options(
        options_for_source("owners", KEYBOARD),
        [Op::AddOutput(1), take_keys()],
    );

    layout.set_keyboard_owner(KeyboardOwner::LockScreen);
    assert!(!layout.keyboard_grabbed());
    check_ops_on_layout(&mut layout, [take_keys()]);
    assert!(!layout.keyboard_grabbed());

    layout.set_keyboard_owner(KeyboardOwner::Layout);
    check_ops_on_layout(&mut layout, [take_keys()]);
    assert!(layout.keyboard_grabbed());

    layout.set_keyboard_owner(KeyboardOwner::Other);
    assert!(!layout.keyboard_grabbed());
    check_ops_on_layout(&mut layout, [take_keys()]);
    assert!(!layout.keyboard_grabbed());

    assert_eq!(
        heard(),
        serde_json::json!([
            ["take", true],
            ["keyboardrelease", "lock"],
            ["take", false],
            ["take", true],
            ["keyboardrelease", "focus"],
            ["take", false],
        ])
    );
}

#[test]
fn the_engine_failing_ends_the_grab_without_a_word() {
    let mut layout = check_ops_with_options(
        options_for_source("failing", KEYBOARD),
        [Op::AddOutput(1), take_keys()],
    );
    assert!(layout.keyboard_grabbed());

    crate::layout::tiling::engine::fail(String::from("test"));
    assert!(!layout.keyboard_grabbed());
    layout.release_keyboard(KeyboardRelease::Click);
    layout.flush_engine();
    assert!(!layout.keyboard_grabbed());
}

#[test]
fn the_engine_hears_when_the_modifiers_change() {
    let mut layout = check_ops_with_options(
        options_for_source("modifiers", KEYBOARD),
        [Op::AddOutput(1)],
    );
    layout.set_modifiers([false, false, false, true]);
    // The same modifiers aren't told again.
    layout.set_modifiers([false, false, false, true]);
    layout.set_modifiers([true, true, false, true]);
    layout.set_modifiers([false; 4]);
    assert_eq!(
        heard(),
        serde_json::json!([
            ["modifierschange", "super", "super"],
            ["modifierschange", "shift+ctrl+super", "shift+ctrl+super"],
            ["modifierschange", "", ""],
        ])
    );
}

use crate::layout::search::Edit;

/// An engine that places windows side by side, searches on request, and tells what it saw through
/// `bento.exposeState`. Windows go by the order the engine saw them.
const SEARCHER: &str = r#"
export const meta = {
    api: 2,
    name: "searcher",
    actions: {
        "group-first-three": { description: "Groups the first three windows." },
        "dissolve": { description: "Dissolves the first group." },
        "search-group": { description: "Searches the first group." },
        "search-workspace": { description: "Searches the first monitor's active workspace." },
        "search-all": { description: "Searches every window." },
        "cancel-search": { description: "Cancels the search." },
        "hang": { description: "Never returns." },
    },
};
export default function create(bento) {
    const log = [];
    const seen = new Map();
    const n = (win) => seen.get(win.id);
    let field = null;
    bento.exposeState(() => {
        const search = bento.searching;
        return {
            log,
            searching: search !== null,
            query: search?.query ?? null,
            matches: search ? search.matches.map(n) : null,
            fieldAttached: field !== null && field.parent !== null,
        };
    });
    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        seen.set(win.id, seen.size + 1);
        const x = (win.workspace.windows.length - 1) * 110;
        win.place({ x, y: 0, w: 100, h: 100 });
        win.focus();
        win.addEventListener("activaterequest", () => log.push(["activate", n(win)]));
    });
    const start = (scope) => {
        const search = bento.search(scope);
        if (search === null) {
            log.push(["refused"]);
            return;
        }
        field = search.field;
        bento.monitors[0].activeWorkspace.tree.append(field);
        field.set({ rect: { x: 0, y: 200, w: 300, h: 30 }, placeholder: "Search" });
        search.addEventListener("change", () => log.push(["change", search.query, search.matches.map(n)]));
        search.addEventListener("end", (e) => log.push(["end", e.picked ? n(e.picked) : null]));
    };
    bento.addEventListener("action", (e) => {
        if (e.name === "group-first-three") {
            bento.createGroup(bento.windows.slice(0, 3));
        } else if (e.name === "dissolve") {
            bento.groups[0].dissolve();
        } else if (e.name === "search-group") {
            start(bento.groups[0]);
        } else if (e.name === "search-workspace") {
            start(bento.monitors[0].activeWorkspace);
        } else if (e.name === "search-all") {
            start(null);
        } else if (e.name === "cancel-search") {
            bento.searching.cancel();
        } else if (e.name === "hang") {
            for (;;) {}
        }
    });
}
"#;

fn titled(id: usize, title: &str) -> Op {
    Op::AddWindow {
        params: TestWindowParams {
            title: Some(title.to_owned()),
            ..TestWindowParams::new(id)
        },
    }
}

fn typing(text: &str) -> Op {
    Op::SearchEdit(Edit::Insert(text.to_owned()))
}

fn action(name: &'static str) -> Op {
    Op::LayoutAction(name, vec![], None)
}

/// A group of the first three windows, whose titles are "Firefox", "Terminal" and "Fire fox",
/// and a fourth window outside it, "Firewall", with a search over the group started.
fn group_search(name: &str) -> Layout<TestWindow> {
    let ops = [
        Op::AddOutput(1),
        titled(1, "Firefox"),
        titled(2, "Terminal"),
        titled(3, "Fire fox"),
        titled(4, "Firewall"),
        action("group-first-three"),
        action("search-group"),
    ];
    check_ops_with_options(options_for_source(name, SEARCHER), ops)
}

fn engine_state() -> serde_json::Value {
    crate::layout::tiling::engine::exposed_state().unwrap()
}

fn focused_window(layout: &Layout<TestWindow>) -> Option<usize> {
    layout.focus().map(|win| win.0.id)
}

#[test]
fn a_search_over_a_group_matches_its_windows_best_match_first() {
    let mut layout = group_search("search-group");
    assert!(layout.search_active());

    // Nothing is typed, so the group's windows match, in the engine's order: "Firewall" isn't in
    // the group. The engine isn't told of a change, since it knew that already.
    let state = engine_state();
    assert_eq!(state["searching"], true);
    assert_eq!(state["query"], "");
    assert_eq!(state["matches"], serde_json::json!([1, 2, 3]));
    assert_eq!(state["log"], serde_json::json!([]));
    assert_eq!(state["fieldAttached"], true);

    // "Fire fox" has the whole word, "Firefox" only starts with it, and "Terminal" drops out.
    check_ops_on_layout(&mut layout, [typing("fire")]);
    let state = engine_state();
    assert_eq!(state["query"], "fire");
    assert_eq!(state["matches"], serde_json::json!([3, 1]));

    // Matches that rank the same stay in the engine's order.
    check_ops_on_layout(&mut layout, [Op::SearchEdit(Edit::Backspace)]);
    assert_eq!(engine_state()["matches"], serde_json::json!([1, 3]));

    check_ops_on_layout(&mut layout, [typing("e")]);
    assert_eq!(engine_state()["matches"], serde_json::json!([3, 1]));
    assert_eq!(
        engine_state()["log"],
        serde_json::json!([
            ["change", "fire", [3, 1]],
            ["change", "fir", [1, 3]],
            ["change", "fire", [3, 1]],
        ])
    );

    check_ops_on_layout(&mut layout, [typing("z")]);
    assert_eq!(engine_state()["matches"], serde_json::json!([]));
}

#[test]
fn enter_picks_the_best_match_and_the_engine_is_asked_to_activate_it() {
    let mut layout = group_search("search-enter");
    // The last window opened has focus.
    assert_eq!(focused_window(&layout), Some(4));

    check_ops_on_layout(&mut layout, [typing("fire"), Op::SearchSubmit]);

    assert!(!layout.search_active());
    assert_eq!(focused_window(&layout), Some(3));
    let state = engine_state();
    assert_eq!(
        state["log"],
        serde_json::json!([["change", "fire", [3, 1]], ["end", 3], ["activate", 3]])
    );
    assert_eq!(state["searching"], false);
    // bento's field doesn't outlive the search.
    assert_eq!(state["fieldAttached"], false);
}

#[test]
fn enter_with_no_match_picks_nothing() {
    let mut layout = group_search("search-no-match");
    check_ops_on_layout(&mut layout, [typing("zzz"), Op::SearchSubmit]);

    assert!(!layout.search_active());
    assert_eq!(focused_window(&layout), Some(4));
    assert_eq!(
        engine_state()["log"],
        serde_json::json!([["change", "zzz", []], ["end", null]])
    );
}

#[test]
fn escape_cancels_the_search_without_picking() {
    let mut layout = group_search("search-escape");
    check_ops_on_layout(&mut layout, [typing("fire"), Op::SearchCancel]);

    assert!(!layout.search_active());
    assert_eq!(focused_window(&layout), Some(4));
    let state = engine_state();
    assert_eq!(
        state["log"],
        serde_json::json!([["change", "fire", [3, 1]], ["end", null]])
    );
    assert_eq!(state["searching"], false);

    // Typing goes nowhere once it's over.
    check_ops_on_layout(&mut layout, [typing("x")]);
    assert_eq!(engine_state()["log"].as_array().unwrap().len(), 2);
}

#[test]
fn the_engine_can_cancel_its_search_and_start_another() {
    let ops = [
        Op::AddOutput(1),
        titled(1, "Firefox"),
        titled(2, "Terminal"),
        action("search-all"),
        // Another search can't start while one runs.
        action("search-all"),
    ];
    let mut layout = check_ops_with_options(options_for_source("search-cancel", SEARCHER), ops);
    assert!(layout.search_active());
    assert_eq!(engine_state()["log"], serde_json::json!([["refused"]]));

    check_ops_on_layout(&mut layout, [typing("term"), action("cancel-search")]);
    assert!(!layout.search_active());
    let state = engine_state();
    assert_eq!(state["searching"], false);
    assert_eq!(state["fieldAttached"], false);
    assert_eq!(
        state["log"],
        serde_json::json!([["refused"], ["change", "term", [2]], ["end", null]])
    );

    // A new search starts over: nothing is typed.
    check_ops_on_layout(&mut layout, [action("search-all")]);
    assert!(layout.search_active());
    assert_eq!(engine_state()["query"], "");
    assert_eq!(engine_state()["matches"], serde_json::json!([1, 2]));
}

#[test]
fn matches_follow_windows_that_open_close_and_change_titles() {
    let ops = [
        Op::AddOutput(1),
        titled(1, "Firefox"),
        titled(2, "Terminal"),
        action("search-all"),
        typing("term"),
        titled(3, "Terminal Two"),
        // It stops matching.
        Op::SetWindowTitle(3, "Notes"),
        Op::Refresh { is_active: true },
        Op::CloseWindow(2),
    ];
    let mut ops = ops.to_vec();
    ops.extend(settle());
    let layout = check_ops_with_options(options_for_source("search-follow", SEARCHER), ops);

    assert!(layout.search_active());
    let state = engine_state();
    assert_eq!(
        state["log"],
        serde_json::json!([
            ["change", "term", [2]],
            ["change", "term", [2, 3]],
            ["change", "term", [2]],
            ["change", "term", []],
        ])
    );
}

#[test]
fn a_search_over_a_workspace_leaves_out_the_windows_on_others() {
    let ops = [
        Op::AddOutput(1),
        titled(1, "Firefox"),
        titled(2, "Firefox private"),
        Op::MoveWindowToWorkspace {
            window_id: Some(2),
            workspace_idx: 1,
        },
        // Moving the focused window follows it, so go back to the first workspace.
        Op::FocusWorkspace(0),
        Op::CompleteAnimations,
        action("search-workspace"),
        typing("fire"),
    ];
    let layout = check_ops_with_options(options_for_source("search-workspace", SEARCHER), ops);
    drop(layout);

    assert_eq!(engine_state()["matches"], serde_json::json!([1]));
}

#[test]
fn a_search_ends_when_its_group_is_gone() {
    let mut layout = group_search("search-group-gone");
    check_ops_on_layout(&mut layout, [action("dissolve")]);

    assert!(!layout.search_active());
    let state = engine_state();
    assert_eq!(state["searching"], false);
    assert_eq!(state["log"], serde_json::json!([["end", null]]));
}

#[test]
fn a_search_ends_when_its_workspace_is_gone() {
    // Window 1 is alone on the first workspace, which is searched. Moving it away empties the
    // workspace while it isn't shown, and bento removes it.
    let ops = [
        Op::AddOutput(1),
        titled(1, "Firefox"),
        action("search-workspace"),
        Op::FocusWorkspaceDown,
        Op::CompleteAnimations,
        titled(2, "Terminal"),
    ];
    let mut layout = check_ops_with_options(options_for_source("search-ws-gone", SEARCHER), ops);
    assert!(layout.search_active());

    check_ops_on_layout(
        &mut layout,
        [Op::MoveWindowToWorkspace {
            window_id: Some(1),
            workspace_idx: 2,
        }],
    );

    assert!(!layout.search_active());
    // The window leaving the workspace empties the matches before the workspace goes.
    assert_eq!(
        engine_state()["log"],
        serde_json::json!([["change", "", []], ["end", null]])
    );
}

#[test]
fn a_search_ends_when_the_engine_starts_over() {
    let mut layout = group_search("search-restart");
    assert!(layout.search_active());

    // An engine that doesn't answer is created again, from where the windows are.
    check_ops_on_layout(&mut layout, [action("hang")]);

    assert!(!layout.search_active());
    assert_eq!(engine_state()["searching"], false);
}

/// An engine that takes the keyboard and searches on request, and logs what happens to its hold.
const KEYS_AND_SEARCH: &str = r#"
export const meta = {
    api: 2,
    name: "keys-and-search",
    actions: { "take-keys": {}, "search": {} },
};
export default function create(bento) {
    const log = [];
    bento.exposeState(() => log);
    bento.addEventListener("keyboardrelease", (e) => log.push(["release", e.reason]));
    bento.addEventListener("action", (e) => {
        if (e.name === "take-keys") log.push(["take", bento.grabKeyboard()]);
        if (e.name === "search") log.push(["search", bento.search(null) !== null]);
    });
}
"#;

#[test]
fn a_search_takes_the_keyboard_from_the_engine() {
    let ops = [Op::AddOutput(1), action("take-keys"), action("search")];
    let layout = check_ops_with_options(options_for_source("keys-search", KEYS_AND_SEARCH), ops);
    assert!(!layout.keyboard_grabbed());
    drop(layout);
    assert_eq!(
        engine_state(),
        serde_json::json!([["take", true], ["search", true], ["release", "focus"]])
    );
}

#[test]
fn the_engine_cant_take_the_keyboard_while_a_search_runs() {
    let ops = [Op::AddOutput(1), action("search"), action("take-keys")];
    let layout = check_ops_with_options(options_for_source("search-keys", KEYS_AND_SEARCH), ops);
    assert!(!layout.keyboard_grabbed());
    drop(layout);
    assert_eq!(
        engine_state(),
        serde_json::json!([["search", true], ["take", false]])
    );
}

#[test]
fn a_search_started_as_another_ends_runs() {
    let source = r#"
        export const meta = { api: 2, name: "again", actions: { "search": {} } };
        export default function create(bento) {
            let starts = 0;
            const start = () => {
                starts++;
                const search = bento.search(null);
                // The first search starts another when it ends.
                if (starts === 1) search.addEventListener("end", start);
            };
            bento.exposeState(() => ({ starts, searching: bento.searching !== null }));
            bento.addEventListener("action", (e) => start());
        }
    "#;
    let ops = [Op::AddOutput(1), action("search"), Op::SearchCancel];
    let layout = check_ops_with_options(options_for_source("again", source), ops);
    assert!(layout.search_active());
    drop(layout);
    assert_eq!(
        engine_state(),
        serde_json::json!({ "starts": 2, "searching": true })
    );
}

#[test]
fn the_engine_takes_the_keyboard_only_for_what_the_person_does() {
    let source = r#"
        export const meta = { api: 2, name: "eager", actions: { "take-keys": {} } };
        export default function create(bento) {
            const log = [];
            bento.exposeState(() => log);
            bento.addEventListener("windowadd", (e) => {
                e.window.place({ x: 0, y: 0, w: 100, h: 100 });
                log.push(["windowadd", bento.grabKeyboard()]);
            });
            bento.addEventListener("action", () => log.push(["action", bento.grabKeyboard()]));
            bento.addEventListener("keyboardrelease", (e) => {
                log.push(["release", e.reason, bento.grabKeyboard()]);
            });
        }
    "#;
    let mut layout = check_ops_with_options(
        options_for_source("eager", source),
        [Op::AddOutput(1), add_window(1), action("take-keys")],
    );
    assert!(layout.keyboard_grabbed());
    // A click elsewhere frees the keyboard, and taking it back right away isn't allowed.
    layout.release_keyboard(KeyboardRelease::Click);
    assert!(!layout.keyboard_grabbed());
    drop(layout);
    assert_eq!(
        engine_state(),
        serde_json::json!([
            ["windowadd", false],
            ["action", true],
            ["release", "click", false],
        ])
    );
}

#[test]
fn a_search_knows_where_its_field_is() {
    let source = r#"
        export const meta = { api: 2, name: "field-place", actions: { "search": {} } };
        export default function create(bento) {
            bento.addEventListener("action", () => {
                const search = bento.search(null);
                const ws = bento.monitors[0].activeWorkspace;
                search.field.set({ rect: { x: 100, y: 100, w: 200, h: 30 } });
                ws.tree.append(search.field);
            });
        }
    "#;
    let layout = check_ops_with_options(
        options_for_source("field-place", source),
        [Op::AddOutput(1), action("search")],
    );
    let output = layout.active_output().unwrap().clone();
    // The camera is at the canvas' origin, so the field is where it's placed.
    assert!(layout.is_on_search_field(&output, Point::from((150., 110.))));
    assert!(!layout.is_on_search_field(&output, Point::from((50., 110.))));
}

/// An engine that places windows side by side and logs the drags of its windows.
const DRAGS: &str = r#"
export const meta = { api: 2, name: "drags", floating: false };
export default function create(bento) {
    const log = [];
    bento.exposeState(() => ({ log }));
    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        const placed = bento.windows.length - 1;
        win.place({ x: placed * 400, y: 0, w: 400, h: 400 });
        win.addEventListener("dragstart", (d) => log.push(["dragstart", d.offset, d.pointer]));
        win.addEventListener("dragmove", (d) => log.push(["dragmove", d.workspace?.id ?? null, d.pointer?.x ?? null]));
        win.addEventListener("dragend", (d) => log.push(["dragend", d.dropped]));
    });
}
"#;

fn drags_log() -> serde_json::Value {
    crate::layout::tiling::engine::exposed_state().unwrap()["log"].clone()
}

/// Opens two windows side by side and starts dragging the second by a point 50 px into it.
fn drag_second_of_two() -> Layout<TestWindow> {
    let ops = [
        Op::AddOutput(1),
        add_window(1),
        add_window(2),
        Op::InteractiveMoveBegin {
            window: 2,
            output_idx: 1,
            px: 450.,
            py: 100.,
        },
    ];
    check_ops_with_options(options_for_source("drags", DRAGS), ops)
}

fn moved(px: f64) -> Op {
    Op::InteractiveMoveUpdate {
        window: 2,
        output_idx: 1,
        px,
        py: 100.,
    }
}

#[test]
fn a_drag_tells_the_engine_where_the_window_is_held() {
    let mut layout = drag_second_of_two();
    layout.flush_engine();
    let ws = layout.active_workspace().unwrap().id().get();
    assert_eq!(
        drags_log(),
        serde_json::json!([["dragstart", { "x": 50, "y": 100 }, { "x": 450, "y": 100 }]])
    );

    // The window stays where the engine has it: bento doesn't carry it.
    let before = format_tiles(&layout);
    check_ops_on_layout(&mut layout, [moved(700.)]);
    assert_eq!(format_tiles(&layout), before);

    check_ops_on_layout(&mut layout, [Op::InteractiveMoveEnd { window: 2 }]);
    layout.flush_engine();
    let log = drags_log();
    let log = log.as_array().unwrap();
    assert_eq!(log[1], serde_json::json!(["dragmove", ws, 700]));
    assert_eq!(log[2], serde_json::json!(["dragend", true]));
}

#[test]
fn a_drag_moves_over_the_engine_once_a_frame_with_the_latest_pointer() {
    let mut layout = drag_second_of_two();
    check_ops_on_layout(&mut layout, [moved(500.), moved(550.), moved(600.)]);

    // The moves wait for the next frame, and then only the latest goes.
    layout.flush_engine();
    let ws = layout.active_workspace().unwrap().id().get();
    let moves = || {
        drags_log()
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry[0] == "dragmove")
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(moves(), [] as [serde_json::Value; 0]);
    layout.send_drag_move();
    assert_eq!(moves(), [serde_json::json!(["dragmove", ws, 600])]);
    layout.send_drag_move();
    assert_eq!(moves(), [serde_json::json!(["dragmove", ws, 600])]);
    check_ops_on_layout(&mut layout, [Op::InteractiveMoveEnd { window: 2 }]);
}

#[test]
fn a_cancelled_drag_tells_the_engine_after_the_last_move() {
    let mut layout = drag_second_of_two();
    check_ops_on_layout(
        &mut layout,
        [moved(600.), Op::InteractiveMoveCancel { window: 2 }],
    );
    layout.flush_engine();
    let log = drags_log();
    let log = log.as_array().unwrap();
    assert_eq!(log[1][0], "dragmove");
    assert_eq!(log[2], serde_json::json!(["dragend", false]));
}

#[test]
fn a_window_closed_while_dragged_ends_the_drag() {
    let mut layout = drag_second_of_two();
    check_ops_on_layout(&mut layout, [moved(600.), Op::CloseWindow(2)]);
    assert!(layout.interactive_move.is_none());
    layout.send_drag_move();
    layout.flush_engine();
    let log = drags_log();
    assert_eq!(log.as_array().unwrap().len(), 1, "{log:?}");
}

#[test]
fn title_buttons_read_like_gnomes_button_layout() {
    use crate::layout::TitleButtons;

    let buttons = |left: &[&str], right: &[&str]| TitleButtons {
        left: left.iter().map(|name| String::from(*name)).collect(),
        right: right.iter().map(|name| String::from(*name)).collect(),
    };
    assert_eq!(
        TitleButtons::parse("appmenu:minimize,maximize,close"),
        buttons(&["appmenu"], &["minimize", "maximize", "close"])
    );
    assert_eq!(
        TitleButtons::parse("close,minimize:"),
        buttons(&["close", "minimize"], &[])
    );
    assert_eq!(TitleButtons::parse(":close"), buttons(&[], &["close"]));
    assert_eq!(TitleButtons::parse(""), buttons(&[], &[]));
}

/// An engine that shows what bento says about title buttons, and counts the config changes.
const TITLE_BUTTONS: &str = r#"
export const meta = { api: 2, name: "title-buttons" };
export default function create(bento) {
    let changes = 0;
    bento.addEventListener("configchange", () => changes++);
    bento.exposeState(() => ({ buttons: bento.monitors[0]?.workspaces[0]?.config.titleButtons, changes }));
}
"#;

#[test]
fn engines_see_the_title_buttons_and_hear_when_they_change() {
    use crate::layout::TitleButtons;

    let mut layout = check_ops_with_options(
        options_for_source("title-buttons", TITLE_BUTTONS),
        [Op::AddOutput(1)],
    );
    layout.flush_engine();
    let state = || crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(state()["buttons"], serde_json::Value::Null);

    assert!(layout.set_title_buttons(Some(TitleButtons::parse("close:maximize"))));
    assert_eq!(
        state()["buttons"],
        serde_json::json!({ "left": ["close"], "right": ["maximize"] })
    );
    assert_eq!(state()["changes"], 1);
    assert!(!layout.set_title_buttons(Some(TitleButtons::parse("close:maximize"))));
}

/// An engine that places windows and closes the focused one with its action.
const CLOSING: &str = r#"
export const meta = { api: 2, name: "closing", actions: { close: {} } };
export default function create(bento) {
    bento.addEventListener("windowadd", (e) => {
        e.window.place({ x: 0, y: 0, w: 100, h: 100 });
        e.window.focus();
    });
    bento.addEventListener("action", (e) => e.window?.close());
}
"#;

#[test]
fn an_engine_can_ask_to_close_a_window_which_bento_takes_once() {
    let mut ops = vec![Op::AddOutput(1), add_window(1)];
    ops.extend(settle());
    let mut layout = check_ops_with_options(options_for_source("closing", CLOSING), ops);
    assert_eq!(layout.take_closes(), [] as [usize; 0]);

    check_ops_on_layout(&mut layout, [action("close")]);
    assert_eq!(layout.take_closes(), [1]);
    assert_eq!(layout.take_closes(), [] as [usize; 0]);
}

#[test]
fn a_window_dropped_between_workspaces_in_the_overview_gets_a_new_one() {
    // In the overview, above the first workspace is where a new one would go.
    let mut ops = vec![Op::AddOutput(1), add_window(1), add_window(2)];
    ops.extend(settle());
    ops.extend([
        Op::ToggleOverview,
        Op::CompleteAnimations,
        Op::InteractiveMoveBegin {
            window: 2,
            output_idx: 1,
            px: 640.,
            py: 360.,
        },
        Op::InteractiveMoveUpdate {
            window: 2,
            output_idx: 1,
            px: 640.,
            py: 1.,
        },
        Op::InteractiveMoveEnd { window: 2 },
    ]);
    ops.extend(settle());
    let layout = check_ops_with_options(options_for("niri"), ops);

    let windows_by_workspace: Vec<Vec<usize>> = layout
        .workspaces()
        .map(|(_, _, ws)| ws.windows().map(|win| *win.id()).collect())
        .collect();
    assert_eq!(windows_by_workspace[0], [2], "{windows_by_workspace:?}");
    assert_eq!(windows_by_workspace[1], [1], "{windows_by_workspace:?}");
}

#[test]
fn a_fullscreen_window_that_floated_floats_again_on_another_workspace_or_monitor() {
    let leave = [
        Op::MoveWindowToWorkspaceDown(true),
        Op::MoveWindowToOutput {
            window_id: None,
            output_id: 2,
            target_ws_idx: None,
        },
    ];
    for leave in leave {
        for maximize in [false, true] {
            let toggle = |on| {
                if maximize {
                    Op::MaximizeWindowToEdges { id: Some(3) }
                } else {
                    Op::SetFullscreenWindow {
                        window: 3,
                        is_fullscreen: on,
                    }
                }
            };
            let mut params = TestWindowParams::new(3);
            params.is_floating = true;
            let layout = check_ops([
                Op::AddOutput(1),
                Op::AddOutput(2),
                Op::AddWindow { params },
                toggle(true),
                leave.clone(),
                toggle(false),
            ]);
            let floats = layout.workspaces().any(|(_, _, ws)| ws.is_floating(&3));
            assert!(floats, "{leave:?}, maximized: {maximize}");
        }
    }
}

#[test]
fn a_window_that_went_fullscreen_and_moved_as_it_was_grabbed_is_dragged_restored() {
    let mut params = TestWindowParams::new(3);
    params.is_floating = true;
    let layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow { params },
        add_window(1),
        Op::InteractiveMoveBegin {
            window: 3,
            output_idx: 1,
            px: 0.,
            py: 0.,
        },
        Op::SetFullscreenWindow {
            window: 3,
            is_fullscreen: true,
        },
        Op::FocusWindow(3),
        Op::MoveWindowToWorkspaceDown(false),
        Op::InteractiveMoveUpdate {
            window: 3,
            output_idx: 1,
            px: 0.,
            py: 0.,
        },
    ]);
    let Some(InteractiveMoveState::Moving(move_)) = &layout.interactive_move else {
        panic!("the window isn't dragged");
    };
    assert!(move_.tile.window().pending_sizing_mode().is_normal());
}
