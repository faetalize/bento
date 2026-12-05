//! Pages that aren't in the app yet. They're in the sidebar and search, and say they're planned,
//! until they're built.

use crate::model::Category;

pub fn audio() -> Category {
    Category::planned("audio", "Audio")
        .icon("ph-speaker-high-symbolic")
        .keywords(&[
            "sound",
            "volume",
            "speakers",
            "microphone",
            "output",
            "input",
        ])
}

pub fn notifications() -> Category {
    Category::planned("notifications", "Notifications")
        .icon("ph-bell-symbolic")
        .keywords(&["do not disturb", "banners", "alerts"])
}

pub fn power() -> Category {
    Category::planned("power", "Power")
        .icon("ph-battery-charging-symbolic")
        .keywords(&[
            "battery",
            "suspend",
            "sleep",
            "screen blank",
            "power profile",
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
