//! Pages that aren't in the app yet. They're in the sidebar and search, and say they're planned,
//! until they're built.

use crate::model::Category;

pub fn displays() -> Category {
    Category::planned("displays", "Displays")
        .icon("ph-monitor-symbolic")
        .keywords(&[
            "monitors",
            "outputs",
            "resolution",
            "scale",
            "refresh rate",
            "vrr",
            "arrangement",
            "rotation",
        ])
}

pub fn tablet() -> Category {
    Category::planned("tablet", "Tablet & Touch")
        .icon("ph-pencil-simple-symbolic")
        .keywords(&[
            "drawing tablet",
            "wacom",
            "pen",
            "touchscreen",
            "map to output",
        ])
}

pub fn startup() -> Category {
    Category::planned("startup", "Startup Apps")
        .icon("ph-rocket-launch-symbolic")
        .keywords(&[
            "autostart",
            "spawn at startup",
            "environment",
            "variables",
            "login",
        ])
}

/// A subpage of Windows.
pub fn window_rules() -> Category {
    Category::planned("window-rules", "Window Rules")
        .icon("ph-app-window-symbolic")
        .keywords(&["apps", "floating", "opacity", "match"])
}

/// A subpage of Multitasking.
pub fn named_workspaces() -> Category {
    Category::planned("workspaces", "Named Workspaces")
        .icon("ph-browsers-symbolic")
        .keywords(&["virtual desktops", "spaces", "open on output"])
}
