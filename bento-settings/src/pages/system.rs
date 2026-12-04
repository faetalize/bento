use crate::model::{Category, Group, Setting};

pub fn category() -> Category {
    Category::settings("system", "System")
        .icon("ph-gear-six-symbolic")
        .keywords(&["general", "misc"])
        .group(
            Group::untitled()
                .setting(
                    Setting::switch("Power Button", "input.disable-power-key-handling", |c| {
                        c.input.disable_power_key_handling
                    })
                    .inverted()
                    .keywords(&["power key", "suspend", "logind"]),
                )
                .setting(
                    Setting::planned("X11 Apps", "xwayland-satellite")
                        .keywords(&["xwayland", "x11", "legacy"]),
                ),
        )
        .group(
            Group::untitled()
                .setting(
                    Setting::text("Screenshot Path", "screenshot-path", |c| {
                        c.screenshot_path.0.clone().unwrap_or_default()
                    })
                    .keywords(&["screenshot", "folder", "pictures"]),
                )
                .setting(
                    Setting::switch(
                        "Config Error Notifications",
                        "config-notification.disable-failed",
                        |c| c.config_notification.disable_failed,
                    )
                    .inverted()
                    .keywords(&["failed", "warning"]),
                ),
        )
        .group(Group::untitled().setting(Setting::page("Environment Variables", "environment")))
        .subpage(super::environment::category())
}
