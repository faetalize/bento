use crate::model::{Category, Group, Setting};

pub fn category() -> Category {
    Category::settings("system", "System")
        .icon("ph-gear-six-symbolic")
        .keywords(&["general", "misc"])
        .group(
            Group::new("Screenshots & Recording")
                .description(
                    "Your own tools take them: Print and the control center's buttons run these \
                     commands, and the recorder's again stops a recording. Left empty, waytator \
                     does, if it's installed.",
                )
                .setting(
                    Setting::text("Screenshot Tool", "screenshot-tool", |c| {
                        c.screenshot_tool.0.clone().unwrap_or_default()
                    })
                    .keywords(&[
                        "screenshot",
                        "capture",
                        "print",
                        "command",
                        "flameshot",
                    ]),
                )
                .setting(
                    Setting::text("Screen Recorder", "screen-recorder", |c| {
                        c.screen_recorder.0.clone().unwrap_or_default()
                    })
                    .keywords(&[
                        "record",
                        "recording",
                        "screencast",
                        "video",
                        "command",
                    ]),
                ),
        )
        .group(
            Group::untitled().setting(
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
