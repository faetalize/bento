//! How workspaces, the overview and switching between windows behave.

use crate::model::{Category, Group, Setting};

pub fn category() -> Category {
    Category::settings("multitasking", "Multitasking")
        .icon("ph-cards-three-symbolic")
        .keywords(&[
            "workspaces",
            "overview",
            "hot corners",
            "alt tab",
            "switching",
        ])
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
                .setting(Setting::planned(
                    "Workspace Shadow",
                    "overview.workspace-shadow",
                )),
        )
        .group(
            Group::new("Hot Corners")
                .setting(Setting::planned(
                    "Top Left",
                    "gestures.hot-corners.top-left",
                ))
                .setting(Setting::planned(
                    "Top Right",
                    "gestures.hot-corners.top-right",
                ))
                .setting(Setting::planned(
                    "Bottom Left",
                    "gestures.hot-corners.bottom-left",
                ))
                .setting(Setting::planned(
                    "Bottom Right",
                    "gestures.hot-corners.bottom-right",
                )),
        )
        .group(
            Group::new("Screen Edges")
                .setting(
                    Setting::planned("Scroll When Dragging", "gestures.dnd-edge-view-scroll")
                        .keywords(&["drag and drop", "dnd", "edge"]),
                )
                .setting(
                    Setting::planned(
                        "Switch Workspace When Dragging",
                        "gestures.dnd-edge-workspace-switch",
                    )
                    .keywords(&["drag and drop", "dnd", "edge"]),
                ),
        )
        .group(
            Group::new("Workspaces")
                .setting(Setting::planned(
                    "Empty Workspace Above First",
                    "layout.empty-workspace-above-first",
                ))
                .setting(
                    Setting::planned(
                        "Repeat Switches Back",
                        "input.workspace-auto-back-and-forth",
                    )
                    .keywords(&["back and forth", "previous workspace"]),
                )
                .setting(Setting::page("Named Workspaces", "workspaces")),
        )
        .group(
            Group::new("Focus")
                .setting(
                    Setting::planned("Pointer Follows Focus", "input.warp-mouse-to-focus")
                        .keywords(&["warp", "teleport", "pointer", "mouse"]),
                )
                .setting(
                    Setting::switch(
                        "Pointer Follows Focused Monitor",
                        "input.warp-mouse-to-focused-monitor",
                        |c| c.input.warp_mouse_to_focused_monitor,
                    )
                    .keywords(&["warp", "teleport", "pointer", "mouse"]),
                ),
        )
        .group(
            Group::new("App Switching")
                .setting(
                    Setting::planned("Window Switcher", "recent-windows").keywords(&[
                        "alt tab",
                        "recent windows",
                        "mru",
                    ]),
                )
                .setting(Setting::planned("Previews", "recent-windows.previews"))
                .setting(Setting::planned(
                    "Open Delay",
                    "recent-windows.open-delay-ms",
                )),
        )
        .subpage(super::planned::named_workspaces())
}
