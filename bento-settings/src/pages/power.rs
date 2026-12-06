//! Power: what the power button does, so far. The power mode, the battery, blanking the screen
//! and suspending aren't here yet.

use crate::model::{Category, Group, Setting};

pub fn category() -> Category {
    Category::settings("power", "Power")
        .icon("ph-battery-charging-symbolic")
        .keywords(&[
            "battery",
            "suspend",
            "sleep",
            "screen blank",
            "power profile",
        ])
        .wip()
        .group(
            Group::untitled().setting(
                Setting::switch("Power Button", "input.disable-power-key-handling", |c| {
                    c.input.disable_power_key_handling
                })
                .inverted()
                .keywords(&["power key", "suspend", "logind"]),
            ),
        )
}
